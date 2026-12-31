//! A password from a password manager at the moment of signing in (VAULT-102, part 5 of the design): the states a person
//! can meet, what may follow what, and which answers each one offers. No secret, no window and no protocol here: the SSH
//! engine's broker drives it, and a remote desktop can do the same.
//!
//! Every way through it ends in [`Phase::Done`] or [`Phase::Stopped`]. From [`Phase::Stopped`] only a person leads on: no state
//! leads to another login, a stored password or a second try by itself.

use crate::external::{CliText, Problem, TrustProblem};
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
    /// The typed database password was wrong, twice.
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
    /// Not on this system, or not in this edition.
    Unavailable,
    /// Anything else the program ended with.
    Failed,
}

impl Stop {
    pub const ALL: [Stop; 15] = [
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
        Stop::Unavailable,
        Stop::Failed,
    ];

    /// What `e` means for the person. `None`: not a matter of the manager (the login's host list, another user, the
    /// keychain); its own message is the right one.
    ///
    /// The words the program printed choose between two of our sentences here and nothing else: they come from outside, can
    /// change with every version, and what they don't match is [`Stop::Failed`] (F16).
    pub fn of(e: &Error) -> Option<Stop> {
        let said = |cli: &CliText, words: &[&str]| match cli {
            CliText::Text(t) => {
                let t = t.to_lowercase();
                words.iter().any(|w| t.contains(w))
            }
            CliText::None | CliText::Withheld => false,
        };
        Some(match e {
            Error::Timeout(_) => Stop::TooSlow,
            Error::Locked { .. } => Stop::Locked,
            Error::NotInstalled(_) => Stop::ProgramMissing,
            Error::Untrusted(u) if u.problem == TrustProblem::Missing => Stop::ProgramMissing,
            Error::Untrusted(_) => Stop::NotTrusted,
            Error::ChangedMeanwhile(_) | Error::SessionChanged => Stop::Changed,
            Error::Rejected(_) => Stop::RefusedElsewhere,
            Error::Provider {
                provider,
                problem,
                cli_text: cli,
            } => match problem {
                Problem::Empty | Problem::BadValue | Problem::TooLong | Problem::TooLarge => {
                    Stop::NotAPassword
                }
                Problem::Busy => Stop::QueueFull,
                Problem::UnsupportedOs => Stop::Unavailable,
                Problem::SignedOut => Stop::NotSignedIn,
                Problem::Start | Problem::Internal => Stop::Failed,
                Problem::Exit(_) => match provider {
                    ProviderKind::KeePassXc if said(cli, &["could not find entry"]) => Stop::NoItem,
                    ProviderKind::KeePassXc if said(cli, &["invalid credentials"]) => {
                        Stop::WrongPassword
                    }
                    ProviderKind::OnePassword if said(cli, &["dismissed", "denied"]) => {
                        Stop::Denied
                    }
                    ProviderKind::OnePassword
                        if said(cli, &["not currently signed in", "no accounts configured"]) =>
                    {
                        Stop::NotSignedIn
                    }
                    ProviderKind::OnePassword if said(cli, &["isn't an item", "isn't a vault"]) => {
                        Stop::NoItem
                    }
                    ProviderKind::Bitwarden if said(cli, &["not found"]) => Stop::NoItem,
                    _ => Stop::Failed,
                },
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
    /// The other tab didn't get to it in time: this one fetches for itself.
    HeldTooLong,
    /// Every last check passed.
    Send,
    /// It ended without a password.
    Failed(Stop),
    /// The person pressed Try again or Get it again.
    Again,
}

/// What the person can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Choice {
    /// Get the password and send it.
    Allow,
    /// Use the typed database password.
    Unlock,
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
    /// The start of a try, for [`Event::Again`].
    consent: bool,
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
            (Consent, Event::Allowed) => Working,
            (DatabasePassword { .. }, Event::Typed) => Working,
            (Working, Event::Slow) => Slow,
            (Working | Slow, Event::Fetched { first: false }) => Holding,
            (Working | Slow, Event::Fetched { first: true }) => return true,
            (Holding, Event::HeldTooLong) => Working,
            (Working | Slow | Holding, Event::Send) => Done,
            // Mistyped: asked once more, without a press in between.
            (Working | Slow, Event::Failed(Stop::WrongPassword)) if !self.wrong => {
                self.wrong = true;
                DatabasePassword { again: true }
            }
            (Stopped(_) | Done, Event::Failed(_)) => return false,
            (_, Event::Failed(why)) => Stopped(why),
            (Stopped(why), Event::Again) if !matches!(why, Stop::Changed) => {
                // The press is the consent.
                self.consent = false;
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
                Stop::Refused | Stop::RefusedElsewhere => &[GetAgain, TypePassword, Cancel],
                Stop::Changed | Stop::Unavailable => &[TypePassword, Cancel],
                // Its session key comes from the environment MyXterm was started in: trying again changes nothing.
                Stop::Locked | Stop::NotSignedIn if self.kind == ProviderKind::Bitwarden => {
                    &[TypePassword, Cancel]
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
        Event::HeldTooLong,
        Event::Send,
        Event::Failed(Stop::Denied),
        Event::Again,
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
                        e == Event::Again && why != Stop::Changed,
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
                let again = c.contains(&Choice::TryAgain) || c.contains(&Choice::GetAgain);
                assert!(!again || s.clone().on(Event::Again), "{why:?}");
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

    #[test]
    fn one_that_was_held_too_long_starts_again() {
        let mut s = AtSignIn::new(OnePassword, false);
        assert!(s.on(Event::Fetched { first: false }));
        assert_eq!(s.phase(), Phase::Holding);
        assert!(s.on(Event::HeldTooLong));
        assert_eq!(s.phase(), Phase::Working);
        assert!(s.on(Event::Fetched { first: true }) && s.on(Event::Send));
        assert_eq!(s.phase(), Phase::Done);
    }

    #[test]
    fn errors_become_the_right_words() {
        let exit = |provider, text: &str| Error::Provider {
            provider,
            problem: Problem::Exit(Some(1)),
            cli_text: CliText::Text(text.into()),
        };
        for (e, want) in [
            (Error::Timeout("x".into()), Stop::TooSlow),
            (Error::NotInstalled("x".into()), Stop::ProgramMissing),
            (Error::ChangedMeanwhile("x".into()), Stop::Changed),
            (Error::Rejected("x".into()), Stop::RefusedElsewhere),
            (
                exit(
                    KeePassXc,
                    "Error while reading the database: Invalid credentials were provided, please try again.",
                ),
                Stop::WrongPassword,
            ),
            (
                exit(KeePassXc, "Could not find entry with path x/y."),
                Stop::NoItem,
            ),
            (
                exit(
                    OnePassword,
                    "authorization prompt dismissed, please try again",
                ),
                Stop::Denied,
            ),
            (
                exit(OnePassword, "account is not currently signed in"),
                Stop::NotSignedIn,
            ),
            (exit(Bitwarden, "Not found."), Stop::NoItem),
            // Words of another manager, and words nobody knows.
            (exit(Bitwarden, "invalid credentials"), Stop::Failed),
            (exit(OnePassword, "something new"), Stop::Failed),
        ] {
            assert_eq!(Stop::of(&e), Some(want), "{e:?}");
        }
        let withheld = Error::Provider {
            provider: KeePassXc,
            problem: Problem::Exit(Some(1)),
            cli_text: CliText::Withheld,
        };
        assert_eq!(Stop::of(&withheld), Some(Stop::Failed));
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
