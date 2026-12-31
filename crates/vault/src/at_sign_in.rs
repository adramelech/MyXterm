//! A password from a password manager at the moment of signing in (VAULT-102, part 5 of the design): the states a person
//! can meet, what may follow what, and which answers each one offers. No secret, no window and no protocol here: the SSH
//! engine's broker drives it, and a remote desktop can do the same.
//!
//! Every way through it ends in [`Phase::Done`] or [`Phase::Stopped`]. From [`Phase::Stopped`] only a person leads on: no state
//! leads to another login, a stored password or a second try by itself.

use crate::external::{Problem, Told, TrustProblem};
use crate::{Error, ProviderKind};
use std::time::Duration;

/// After this long the card says that the manager may be asking in its own window.
pub const SLOW: Duration = Duration::from_secs(3);

/// Why nothing was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stop {
    /// No answer within the time limit.
    TooSlow,
    /// Locked, as the manager's own status says.
    Locked,
    /// Nobody is signed in to the manager's program.
    NotSignedIn,
    /// The person refused in the manager's own window.
    Denied,
    /// The typed database password was wrong, twice, or the database needs a key file as well: KeePassXC says the same.
    WrongPassword,
    /// The manager's program isn't on this computer (any more).
    ProgramMissing,
    /// It is there, but the person hasn't confirmed it, it changed since, or others could change it.
    NotTrusted,
    /// The manager has no such item.
    NoItem,
    /// The item gives no password: empty, several lines, too long.
    NotAPassword,
    /// The login or its session was changed since the sign-in began.
    Changed,
    /// Too many fetches wait.
    QueueFull,
    /// This server refused the password just now.
    Refused,
    /// A server refused it earlier, or in another tab.
    RefusedElsewhere,
    /// Another tab sent the same password and its server never said whether it is right.
    Unanswered,
    /// The manager's app isn't running.
    AppClosed,
    /// Not on this system, or not in this edition.
    Unavailable,
    /// Anything else the program ended with.
    Failed,
}

impl Stop {
    pub const ALL: [Stop; 17] = [
        Stop::TooSlow,
        Stop::Locked,
        Stop::NotSignedIn,
        Stop::Denied,
        Stop::WrongPassword,
        Stop::ProgramMissing,
        Stop::NotTrusted,
        Stop::NoItem,
        Stop::NotAPassword,
        Stop::Changed,
        Stop::QueueFull,
        Stop::Refused,
        Stop::RefusedElsewhere,
        Stop::Unanswered,
        Stop::AppClosed,
        Stop::Unavailable,
        Stop::Failed,
    ];

    /// What `e` means for the person. `None`: not a matter of the manager (the login's host list, another user, the
    /// keychain); its own message is the right one.
    pub fn of(e: &Error) -> Option<Stop> {
        Some(match e {
            Error::Timeout(_) => Stop::TooSlow,
            Error::Locked { .. } => Stop::Locked,
            Error::NotInstalled(_) => Stop::ProgramMissing,
            Error::Untrusted(u) if u.problem == TrustProblem::Missing => Stop::ProgramMissing,
            Error::Untrusted(_) => Stop::NotTrusted,
            Error::ChangedMeanwhile(_) | Error::SessionChanged => Stop::Changed,
            Error::Rejected(_) => Stop::RefusedElsewhere,
            Error::Provider { problem, .. } => match problem {
                Problem::Empty | Problem::BadValue | Problem::TooLong | Problem::TooLarge => {
                    Stop::NotAPassword
                }
                Problem::Busy => Stop::QueueFull,
                Problem::UnsupportedOs => Stop::Unavailable,
                Problem::SignedOut => Stop::NotSignedIn,
                Problem::Told(told) => match told {
                    Told::NoItem => Stop::NoItem,
                    Told::NoPassword => Stop::NotAPassword,
                    Told::WrongPassword => Stop::WrongPassword,
                    Told::Denied => Stop::Denied,
                    Told::NotAnswered => Stop::TooSlow,
                    Told::AppClosed => Stop::AppClosed,
                },
                Problem::Start | Problem::Internal | Problem::Exit(_) => Stop::Failed,
            },
            _ => return None,
        })
    }
}

/// Where one fetch is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    /// Nothing was run. A person has to agree first: nobody pressed Connect just now, the session is PROD, or the login
    /// asks before each use.
    Consent,
    /// The password of the KeePassXC database is needed; typing it is the consent, too. `again`: the first was wrong.
    DatabasePassword { again: bool },
    /// The program runs, or waits for its turn.
    Working,
    /// The same for more than [`SLOW`].
    Slow,
    /// The password is there; another tab tries the same one first.
    Holding,
    /// Nothing was sent.
    Stopped(Stop),
    /// The password goes to the server.
    Done,
}

/// What happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The person agreed.
    Allowed,
    /// The database password was typed.
    Typed,
    /// [`SLOW`] is over.
    Slow,
    /// The password came; `first`: no other tab tries it before.
    Fetched { first: bool },
    /// Every last check passed.
    Send,
    /// It ended without a password.
    Failed(Stop),
    /// The person pressed Try again, or gave a new session key. It says "look again", not "send it": who hadn't agreed yet
    /// is still asked.
    Again,
    /// The person pressed Get it again: that agrees to the fetch and to one more send to this server.
    GetAgain,
}

/// What the person can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Choice {
    /// Get the password and send it.
    Allow,
    /// Use the typed database password.
    Unlock,
    /// Use the pasted session key.
    UseKey,
    /// Do the same again.
    TryAgain,
    /// The same for a password that a server refused: it may have been changed in the manager.
    GetAgain,
    /// The page where the program is confirmed.
    OpenCredentials,
    /// Leave the manager alone and type the password of the server.
    TypePassword,
    /// End the connection.
    Cancel,
}

/// One fetch on its way to one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtSignIn {
    kind: ProviderKind,
    phase: Phase,
    /// Nobody agreed yet, and somebody must. Only a button that names the send clears it.
    consent: bool,
    /// The person asked for a refused password again.
    again: bool,
    /// A wrong database password was typed once.
    wrong: bool,
}

impl AtSignIn {
    /// `consent`: a person must agree before anything runs.
    pub fn new(kind: ProviderKind, consent: bool) -> AtSignIn {
        let mut s = AtSignIn {
            kind,
            phase: Phase::Working,
            consent,
            again: false,
            wrong: false,
        };
        s.phase = s.first();
        s
    }

    /// One that begins with what is known already.
    pub fn stopped(kind: ProviderKind, why: Stop) -> AtSignIn {
        AtSignIn {
            phase: Phase::Stopped(why),
            ..AtSignIn::new(kind, false)
        }
    }

    fn first(&self) -> Phase {
        match self.kind {
            ProviderKind::KeePassXc => Phase::DatabasePassword { again: false },
            _ if self.consent => Phase::Consent,
            _ => Phase::Working,
        }
    }

    /// The person asked for a password that a server refused: it may go to this server once more.
    pub fn asked_again(&self) -> bool {
        self.again
    }

    /// Bitwarden waits for a session key: the card has a field for it.
    pub fn takes_session_key(&self) -> bool {
        self.kind == ProviderKind::Bitwarden
            && matches!(self.phase, Phase::Stopped(Stop::Locked | Stop::NotSignedIn))
    }

    pub fn provider(&self) -> ProviderKind {
        self.kind
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Takes `e` in; `false`, and nothing changes, when it can't happen here.
    #[must_use]
    pub fn on(&mut self, e: Event) -> bool {
        use Phase::*;
        let next = match (self.phase, e) {
            (Consent, Event::Allowed) | (DatabasePassword { .. }, Event::Typed) => {
                self.consent = false;
                Working
            }
            (Working, Event::Slow) => Slow,
            (Working | Slow, Event::Fetched { first: false }) => Holding,
            (Working | Slow, Event::Fetched { first: true }) => return true,
            (Working | Slow | Holding, Event::Send) => Done,
            // Mistyped: asked once more, without a press in between.
            (Working | Slow, Event::Failed(Stop::WrongPassword))
                if !self.wrong && self.kind == ProviderKind::KeePassXc =>
            {
                self.wrong = true;
                DatabasePassword { again: true }
            }
            (Stopped(_) | Done, Event::Failed(_)) => return false,
            (_, Event::Failed(why)) => Stopped(why),
            (Stopped(why), Event::Again | Event::GetAgain) if !matches!(why, Stop::Changed) => {
                if e == Event::GetAgain {
                    self.consent = false;
                    self.again = true;
                }
                self.wrong = false;
                self.first()
            }
            _ => return false,
        };
        self.phase = next;
        true
    }

    /// The answers of this state, the leading one first. Empty in [`Phase::Done`].
    pub fn choices(&self) -> &'static [Choice] {
        use Choice::*;
        match self.phase {
            Phase::Consent => &[Allow, TypePassword, Cancel],
            Phase::DatabasePassword { .. } => &[Unlock, TypePassword, Cancel],
            Phase::Working => &[Cancel],
            Phase::Slow | Phase::Holding => &[TypePassword, Cancel],
            Phase::Stopped(why) => match why {
                Stop::ProgramMissing | Stop::NotTrusted => {
                    &[OpenCredentials, TryAgain, TypePassword, Cancel]
                }
                Stop::Refused | Stop::RefusedElsewhere | Stop::Unanswered => {
                    &[GetAgain, TypePassword, Cancel]
                }
                Stop::Changed | Stop::Unavailable => &[TypePassword, Cancel],
                Stop::Locked | Stop::NotSignedIn if self.takes_session_key() => {
                    &[UseKey, TypePassword, Cancel]
                }
                _ => &[TryAgain, TypePassword, Cancel],
            },
            Phase::Done => &[],
        }
    }

    /// Whether a person has something to do here: a tab in the background says so.
    pub fn wants_a_person(&self) -> bool {
        !matches!(self.phase, Phase::Working | Phase::Holding | Phase::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ProviderKind::{Bitwarden, KeePassXc, OnePassword};

    const EVENTS: [Event; 9] = [
        Event::Allowed,
        Event::Typed,
        Event::Slow,
        Event::Fetched { first: true },
        Event::Fetched { first: false },
        Event::Send,
        Event::Failed(Stop::Denied),
        Event::Again,
        Event::GetAgain,
    ];

    fn at(kind: ProviderKind, phase: Phase) -> AtSignIn {
        AtSignIn {
            phase,
            ..AtSignIn::new(kind, true)
        }
    }

    #[test]
    fn nothing_runs_before_a_person_agreed_where_one_must() {
        for kind in [OnePassword, Bitwarden] {
            assert_eq!(AtSignIn::new(kind, false).phase(), Phase::Working);
            let mut s = AtSignIn::new(kind, true);
            assert_eq!(s.phase(), Phase::Consent);
            for e in EVENTS {
                let mut s = s.clone();
                let went = s.on(e);
                assert_eq!(
                    went,
                    matches!(e, Event::Allowed | Event::Failed(_)),
                    "{e:?}"
                );
            }
            assert!(s.on(Event::Allowed));
            assert_eq!(s.phase(), Phase::Working);
        }
        // Typing the database password is the consent: one card, not two.
        for consent in [false, true] {
            let mut s = AtSignIn::new(KeePassXc, consent);
            assert_eq!(s.phase(), Phase::DatabasePassword { again: false });
            assert!(!s.on(Event::Allowed));
            assert!(s.on(Event::Typed));
            assert_eq!(s.phase(), Phase::Working);
        }
    }

    #[test]
    fn a_wrong_database_password_is_asked_once_more_and_then_it_ends() {
        let mut s = AtSignIn::new(KeePassXc, false);
        let wrong = Event::Failed(Stop::WrongPassword);
        assert!(s.on(Event::Typed) && s.on(wrong));
        assert_eq!(s.phase(), Phase::DatabasePassword { again: true });
        assert!(s.on(Event::Typed) && s.on(Event::Slow) && s.on(wrong));
        assert_eq!(s.phase(), Phase::Stopped(Stop::WrongPassword));
        assert!(s.on(Event::Again));
        assert_eq!(s.phase(), Phase::DatabasePassword { again: false });
    }

    #[test]
    fn from_a_stop_only_a_press_leads_on() {
        for kind in ProviderKind::ALL {
            for why in Stop::ALL {
                for e in EVENTS {
                    let mut s = AtSignIn::stopped(kind, why);
                    let went = s.on(e);
                    assert_eq!(
                        went,
                        matches!(e, Event::Again | Event::GetAgain) && why != Stop::Changed,
                        "{why:?} {e:?}"
                    );
                    assert!(s.phase() != Phase::Done && s.phase() != Phase::Holding);
                }
                let s = AtSignIn::stopped(kind, why);
                let c = s.choices();
                assert!(c.len() <= 4 && s.wants_a_person());
                assert!(
                    c.ends_with(&[Choice::TypePassword, Choice::Cancel]),
                    "{why:?}"
                );
                // A button that does nothing is not offered.
                let again = [Choice::TryAgain, Choice::UseKey]
                    .iter()
                    .any(|b| c.contains(b));
                assert!(!again || s.clone().on(Event::Again), "{why:?}");
                let get = c.contains(&Choice::GetAgain);
                assert!(!get || s.clone().on(Event::GetAgain), "{why:?}");
                assert_eq!(
                    s.takes_session_key(),
                    c.contains(&Choice::UseKey),
                    "{why:?}"
                );
            }
        }
        let mut done = at(OnePassword, Phase::Done);
        assert!(EVENTS.iter().all(|e| !done.on(*e)));
        assert!(done.choices().is_empty());
    }

    #[test]
    fn every_state_that_waits_can_be_left() {
        for phase in [
            Phase::Consent,
            Phase::DatabasePassword { again: true },
            Phase::Working,
            Phase::Slow,
            Phase::Holding,
        ] {
            let s = at(OnePassword, phase);
            assert!(s.choices().contains(&Choice::Cancel), "{phase:?}");
            assert!(s.clone().on(Event::Failed(Stop::Changed)), "{phase:?}");
        }
    }

    /// PASSWORD_MANAGERS_CODE_R1, M1: "Try again" says "look again". Only a button that names the send agrees to it.
    #[test]
    fn trying_again_is_no_consent() {
        let stops = Stop::ALL.into_iter().filter(|w| *w != Stop::Changed);
        for why in stops {
            for kind in [OnePassword, Bitwarden] {
                // It failed before anybody was asked, however often it is tried.
                let mut s = AtSignIn::new(kind, true);
                for _ in 0..2 {
                    assert!(s.on(Event::Failed(why)) && s.on(Event::Again));
                    assert_eq!(s.phase(), Phase::Consent, "{why:?}");
                    assert!(!s.asked_again());
                }
                // Agreed once: a try after that needs no second question.
                assert!(s.on(Event::Allowed) && s.on(Event::Failed(why)) && s.on(Event::Again));
                assert_eq!(s.phase(), Phase::Working, "{why:?}");
                // "Get it again" says what it does.
                let mut s = AtSignIn::new(kind, true);
                assert!(s.on(Event::Failed(why)) && s.on(Event::GetAgain));
                assert_eq!(s.phase(), Phase::Working, "{why:?}");
                assert!(s.asked_again());
            }
            let mut s = AtSignIn::new(KeePassXc, true);
            assert!(s.on(Event::Typed) && s.on(Event::Failed(why)));
            if s.phase() == Phase::Stopped(why) {
                assert!(s.on(Event::Again));
            }
            assert!(matches!(s.phase(), Phase::DatabasePassword { .. }));
        }
    }

    #[test]
    fn one_that_was_held_can_send_or_stop() {
        let mut s = AtSignIn::new(OnePassword, false);
        assert!(s.on(Event::Fetched { first: false }));
        assert_eq!(s.phase(), Phase::Holding);
        let mut left = s.clone();
        assert!(s.on(Event::Send));
        assert_eq!(s.phase(), Phase::Done);
        assert!(left.on(Event::Failed(Stop::Unanswered)));
        assert!(!left.choices().contains(&Choice::TryAgain));
    }

    #[test]
    fn errors_become_the_right_words() {
        let of = |problem| crate::external::provider_err(OnePassword, problem);
        for (e, want) in [
            (Error::Timeout("x".into()), Stop::TooSlow),
            (Error::NotInstalled("x".into()), Stop::ProgramMissing),
            (Error::ChangedMeanwhile("x".into()), Stop::Changed),
            (Error::Rejected("x".into()), Stop::RefusedElsewhere),
            (of(Problem::SignedOut), Stop::NotSignedIn),
            (of(Problem::Told(Told::NoItem)), Stop::NoItem),
            (of(Problem::Told(Told::NoPassword)), Stop::NotAPassword),
            (of(Problem::Told(Told::WrongPassword)), Stop::WrongPassword),
            (of(Problem::Told(Told::Denied)), Stop::Denied),
            (of(Problem::Told(Told::NotAnswered)), Stop::TooSlow),
            (of(Problem::Told(Told::AppClosed)), Stop::AppClosed),
            (of(Problem::Exit(Some(1))), Stop::Failed),
        ] {
            assert_eq!(Stop::of(&e), Some(want), "{e:?}");
        }
        for problem in [Problem::Empty, Problem::BadValue, Problem::TooLong] {
            let e = crate::external::provider_err(OnePassword, problem);
            assert_eq!(Stop::of(&e), Some(Stop::NotAPassword));
        }
        let rule = Error::HostNotAllowed {
            id: "x".into(),
            host: "y".into(),
        };
        assert_eq!(Stop::of(&rule), None);
    }
}
