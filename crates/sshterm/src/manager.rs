//! A password from 1Password, Bitwarden or KeePassXC while signing in (VAULT-102). The states are
//! [`myxterm_vault::at_sign_in`]'s; here they meet the engine's prompt, the pane's card and the shared fetch queue.
//!
//! The order is always: every rule of the login against this hop (step 1), the fetch, the other tabs that got the same
//! password (one tries it first), every rule again on the record as it is by then, the saved session, then the server.
//! Whatever fails, nothing else is sent instead: only a person's press leads on.
//!
//! What can be known, or has to be typed, without the server is asked before the connection is made
//! ([`UiBroker::before_connecting`]): a server closes one that waits too long for its sign-in.

use crate::broker::{
    Ask, CredentialPlan, Gone, InFlight, RememberOffer, Reply, UiBroker, is_kbd_declined,
    now_or_blocking, refusal_text, stale_text,
};
use myxterm_ssh::{HopLabel, PromptKindTag, Secret};
use myxterm_vault::at_sign_in::{AtSignIn, Choice, Event, Phase, SLOW, Stop};
use myxterm_vault::external::{DEFAULT_TIMEOUT, session_key};
use myxterm_vault::queue::{Fetched, Go};
use myxterm_vault::{
    Cancel, Destination, Error, ExternalRef, FetchOptions, PendingRelease, ProviderKind,
    Secret as VaultSecret,
};
use std::path::PathBuf;

/// Whether this connection may ask a password manager.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Managers {
    /// Never: nobody is there, or this kind of connection doesn't do it yet.
    #[default]
    Never,
    /// Only after a press in the pane (nobody pressed Connect for this connection just now).
    Ask,
    /// A person pressed Connect for this very connection: that is the consent. PROD and a login that asks before each use
    /// still ask.
    OnConnect,
}

/// What the pane's card shows. No secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerCard {
    pub hop: HopLabel,
    /// The login's name.
    pub login: String,
    pub at: AtSignIn,
    /// Which item of the manager, as the login names it (a reference, no secret).
    pub item: Option<String>,
    /// The program that is run, or that isn't trusted.
    pub program: Option<PathBuf>,
    /// KeePassXC: the database's file name.
    pub database: Option<String>,
    /// What the program printed, cleaned and cut. Its words, not ours: only ever shown folded and marked as such.
    pub said: Option<String>,
}

/// Why no password goes out by itself.
pub(crate) enum Unsent {
    /// The ordinary card follows, with this note.
    Type(Option<String>),
    /// The person ended the sign-in.
    End,
}

pub(crate) fn say(text: String) -> Unsent {
    Unsent::Type(Some(text))
}

/// One login on its way to one hop.
pub(crate) struct Way<'a> {
    pub hop: HopLabel,
    pub kind: ProviderKind,
    pub plan: &'a CredentialPlan,
    pub prod: bool,
    pub tag: PromptKindTag,
}

/// What was settled before the connection was made.
pub(crate) struct Ready {
    at: AtSignIn,
    /// The typed password of the database. Used once, wiped when the hop is signed in or the attempt ends.
    typed: Option<VaultSecret>,
}

#[derive(Default)]
struct Shown {
    item: Option<String>,
    program: Option<PathBuf>,
    database: Option<String>,
    said: Option<String>,
}

impl Shown {
    fn of(pending: &PendingRelease) -> Shown {
        Shown {
            item: pending.source.as_ref().map(ExternalRef::summary),
            program: pending.executable.as_ref().map(|e| e.executed.clone()),
            database: match &pending.source {
                Some(ExternalRef::KeePassXc { database_path, .. }) => database_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned()),
                _ => None,
            },
            said: None,
        }
    }
}

/// "The server refused the password from 1Password." for the pane's notes.
pub(crate) fn refused_text(kind: ProviderKind, label: &str) -> String {
    format!(
        "The server refused the password from {} (\"{label}\").",
        kind.name()
    )
}

/// The connection ended while a manager was asked.
pub(crate) fn server_closed_text(kind: ProviderKind) -> String {
    format!(
        "The server ended the connection while {} was waiting. Connect again.",
        kind.name()
    )
}

impl UiBroker {
    /// Whether a manager may be asked for this connection at all.
    pub(crate) fn asks_managers(&self) -> bool {
        self.managers() != Managers::Never && self.somebody_is_here()
    }

    fn start(&self, way: &Way<'_>) -> AtSignIn {
        let consent =
            self.managers() != Managers::OnConnect || way.prod || way.plan.require_presence;
        AtSignIn::new(way.kind, consent)
    }

    fn card_of(&self, way: &Way<'_>, at: &AtSignIn, shown: &Shown) -> ManagerCard {
        ManagerCard {
            hop: way.hop.clone(),
            login: way.plan.label.clone(),
            at: at.clone(),
            item: shown.item.clone(),
            program: shown.program.clone(),
            database: shown.database.clone(),
            said: shown.said.clone(),
        }
    }

    async fn put(&self, card: ManagerCard) -> Reply {
        (self.ask(Ask::Manager(Box::new(card)), None, RememberOffer::None)).await
    }

    /// Shows a state that waits for a person and takes the answer in.
    async fn person(
        &self,
        way: &Way<'_>,
        at: &mut AtSignIn,
        shown: &Shown,
    ) -> Result<Option<VaultSecret>, Unsent> {
        match self.put(self.card_of(way, at, shown)).await {
            Reply::DatabasePassword(s) if !s.expose().is_empty() && at.on(Event::Typed) => {
                Ok(Some(VaultSecret::from_slice(s.expose().as_bytes())))
            }
            Reply::SessionKey(s) if at.takes_session_key() => {
                // Not one: the same card again (the pane said so already).
                if let Some(key) = session_key(s.expose())
                    && let Some(q) = self.vault().and_then(|v| v.fetches())
                    && at.on(Event::Again)
                {
                    q.providers().get(way.kind).set_session(Some(key));
                }
                Ok(None)
            }
            Reply::Manager(c) if at.choices().contains(&c) => match c {
                Choice::Allow if at.on(Event::Allowed) => Ok(None),
                Choice::TryAgain | Choice::GetAgain
                    if at.on(match c {
                        // The person says that it was changed in the manager. Only this sign-in knows that until a server
                        // accepts it: the mark stays for everybody else.
                        Choice::GetAgain => Event::GetAgain,
                        _ => Event::Again,
                    }) =>
                {
                    if let Some(q) = self.vault().and_then(|v| v.fetches()) {
                        q.providers().get(way.kind).look_again();
                    }
                    Ok(None)
                }
                Choice::TypePassword => Err(Unsent::Type(None)),
                _ => Err(Unsent::End),
            },
            _ => Err(Unsent::End),
        }
    }

    /// Step 1: every rule for this hop, and the program. Nothing runs. `again`: the person asked for a refused one again.
    async fn prepare(&self, way: &Way<'_>, again: bool) -> Result<PendingRelease, Error> {
        let vault = self.vault().ok_or(Error::Unsupported)?;
        let (id, hop, prod) = (way.plan.id.clone(), way.hop.clone(), way.prod);
        let confirmed = way.plan.require_presence;
        let pending = now_or_blocking(move || {
            vault.prepare_external(
                &id,
                &Destination {
                    user: Some(&hop.user),
                    host: &hop.host,
                    encrypted: true,
                    prod,
                    // A jump hop gets only a login that names it exactly.
                    exact_scope: !hop.is_target(),
                    confirmed,
                    in_band: false,
                },
                again,
            )
        })
        .await
        .unwrap_or_else(|| Err(Error::Backend("reading it failed unexpectedly".into())))?;
        // It was a manager's when the sign-in began.
        if pending.provider() != Some(way.kind) {
            return Err(Error::ChangedMeanwhile(pending.id));
        }
        Ok(pending)
    }

    /// Takes an error into the state, or says why the ordinary card follows.
    fn take_error(
        &self,
        way: &Way<'_>,
        at: &mut AtSignIn,
        shown: &mut Shown,
        e: Error,
    ) -> Result<(), Unsent> {
        let Some(why) = Stop::of(&e) else {
            return Err(say(refusal_text(&way.plan.label, &way.hop.user, &e)));
        };
        shown.said = e.cli_text();
        if let Error::Untrusted(u) = &e {
            shown.program = (u.found.as_ref().or(u.confirmed.as_ref())).map(|p| p.executed.clone());
        }
        match at.on(Event::Failed(why)) {
            true => Ok(()),
            false => Err(Unsent::Type(None)),
        }
    }

    /// What can be settled without the server, for every hop whose own login is in a password manager: the program is there
    /// and trusted, the manager isn't known to be locked, the database password is typed. False: the person ended it.
    ///
    /// Every other rule waits for the sign-in, which says it in its own words.
    pub(crate) async fn before_connecting(&self, target: &HopLabel) -> bool {
        if !self.asks_managers() {
            return true;
        }
        let ways = self.manager_ways(target);
        if ways.is_empty() {
            return true;
        }
        let _gone = Gone(self.sender());
        for way in ways {
            let (mut at, mut shown) = (self.start(&way), Shown::default());
            let ready = loop {
                if matches!(at.phase(), Phase::Stopped(_)) {
                    match self.person(&way, &mut at, &shown).await {
                        Ok(_) => continue,
                        Err(Unsent::Type(_)) => break None,
                        Err(Unsent::End) => return false,
                    }
                }
                let pending = match self.prepare(&way, at.asked_again()).await {
                    Ok(p) => p,
                    Err(e) => {
                        let now = matches!(
                            Stop::of(&e),
                            Some(
                                Stop::Locked
                                    | Stop::ProgramMissing
                                    | Stop::NotTrusted
                                    | Stop::Unavailable
                            )
                        );
                        if now && self.take_error(&way, &mut at, &mut shown, e).is_ok() {
                            continue;
                        }
                        break Some(Ready { at, typed: None });
                    }
                };
                shown = Shown::of(&pending);
                let mut typed = None;
                if matches!(at.phase(), Phase::DatabasePassword { .. }) {
                    typed = match self.person(&way, &mut at, &shown).await {
                        Ok(t) => t,
                        Err(Unsent::Type(_)) => break None,
                        Err(Unsent::End) => return false,
                    };
                }
                break Some(Ready { at, typed });
            };
            self.settled(way.hop.index, ready);
        }
        true
    }

    /// The password for this hop's question from the login's manager. `refused`: this very server just refused the one from
    /// there. The caller checked the question, the host key and the place.
    pub(crate) async fn ask_manager(&self, way: &Way<'_>, refused: bool) -> Result<Secret, Unsent> {
        let (mut at, mut typed) = match self.take_settled(way.hop.index) {
            Some(r) => (r.at, r.typed),
            None => (self.start(way), None),
        };
        let kbd = way.tag == PromptKindTag::KeyboardInteractive;
        if refused {
            at = AtSignIn::stopped(way.kind, Stop::Refused);
        } else if kbd && is_kbd_declined(&way.plan.id) {
            // Whoever has to agree first still has to.
            let _ = at.on(Event::Failed(Stop::RefusedElsewhere));
        }
        let _gone = Gone(self.sender());
        let mut shown = Shown::default();
        loop {
            if matches!(at.phase(), Phase::Stopped(_)) {
                // Typed for a try that is over.
                typed = None;
                self.person(way, &mut at, &shown).await?;
                continue;
            }
            let pending = match self.prepare(way, at.asked_again()).await {
                Ok(p) => p,
                Err(e) => {
                    self.take_error(way, &mut at, &mut shown, e)?;
                    continue;
                }
            };
            shown = Shown::of(&pending);
            if matches!(at.phase(), Phase::Consent | Phase::DatabasePassword { .. }) {
                typed = self.person(way, &mut at, &shown).await?;
            }
            if at.phase() != Phase::Working {
                return Err(Unsent::Type(None));
            }
            self.fetching(Some(way.kind));
            let got = self
                .fetch(way, &mut at, &shown, &pending, typed.take())
                .await;
            self.fetching(None);
            let fetched = match got? {
                Ok(Got::It(f)) => f,
                Ok(Got::Unanswered) => {
                    if !at.on(Event::Failed(Stop::Unanswered)) {
                        return Err(Unsent::Type(None));
                    }
                    continue;
                }
                Err(e) => {
                    self.take_error(way, &mut at, &mut shown, e)?;
                    continue;
                }
            };
            let Fetched { secret, turn } = fetched;
            let Some(vault) = self.vault() else {
                return Err(Unsent::Type(None));
            };
            let still = way.plan.still.clone();
            let last = now_or_blocking(move || {
                let released = vault.finish_external(pending, secret);
                // The last look, after everything that takes time.
                still.holds().then_some(released)
            })
            .await;
            let released = match last {
                Some(Some(Ok(r))) => r,
                Some(Some(Err(e))) => {
                    self.take_error(way, &mut at, &mut shown, e)?;
                    continue;
                }
                Some(None) => return Err(say(stale_text(&way.plan.label))),
                None => {
                    let e = Error::Backend("reading it failed unexpectedly".into());
                    self.take_error(way, &mut at, &mut shown, e)?;
                    continue;
                }
            };
            // Another tab's server may have refused it to the same kind of question since.
            if kbd && !at.asked_again() && is_kbd_declined(&way.plan.id) {
                self.take_error(
                    way,
                    &mut at,
                    &mut shown,
                    Error::Rejected(way.plan.id.clone()),
                )?;
                continue;
            }
            let Ok(text) = std::str::from_utf8(released.secret.expose()) else {
                return Err(say(format!(
                    "\"{}\" isn't valid text, so it can't be sent as a password. Type the password.",
                    way.plan.label
                )));
            };
            if !at.on(Event::Send) {
                return Err(Unsent::Type(None));
            }
            let secret = Secret::new(text);
            self.sent(InFlight::from_manager(way, at.asked_again(), turn));
            return Ok(secret);
        }
    }

    /// One run of the program, or a place in another's, with the card that says so.
    async fn fetch(
        &self,
        way: &Way<'_>,
        at: &mut AtSignIn,
        shown: &Shown,
        pending: &PendingRelease,
        typed: Option<VaultSecret>,
    ) -> Result<Result<Got, Error>, Unsent> {
        let queue = self.vault().and_then(|v| v.fetches());
        let (Some(queue), Some(source), Some(program)) =
            (queue, pending.source.clone(), pending.executable.clone())
        else {
            return Ok(Err(Error::Unsupported));
        };
        let unlock = typed.map(|pw| {
            let once = std::sync::Mutex::new(Some(pw));
            Box::new(move |_: ProviderKind, _: &str| once.lock().ok()?.take())
                as myxterm_vault::external::OwnedUnlockPrompt
        });
        // Dropped with this future (the tab closed, the attempt ended): that takes this waiter out.
        let answer = queue
            .fetch(
                source,
                program,
                FetchOptions {
                    timeout: DEFAULT_TIMEOUT,
                    cancel: Cancel::new(),
                    unlock,
                },
            )
            .result();
        tokio::pin!(answer);
        let slow = tokio::time::sleep(SLOW);
        tokio::pin!(slow);
        let mut card = Box::pin(self.put(self.card_of(way, at, shown)));
        let fetched = loop {
            tokio::select! {
                biased;
                r = &mut answer => match r {
                    Ok(f) => break f,
                    Err(e) => return Ok(Err(e)),
                },
                r = &mut card => return Err(left(r)),
                () = &mut slow, if at.phase() == Phase::Working => {
                    if at.on(Event::Slow) {
                        card = Box::pin(self.put(self.card_of(way, at, shown)));
                    }
                }
            }
        };
        let first = fetched.turn.is_first();
        if !at.on(Event::Fetched { first }) {
            return Err(Unsent::Type(None));
        }
        if first {
            return Ok(Ok(Got::It(fetched)));
        }
        card = Box::pin(self.put(self.card_of(way, at, shown)));
        let until = tokio::time::Instant::now() + HELD_AT_MOST;
        let go = loop {
            let due = tokio::time::Instant::from_std(fetched.turn.due()).min(until);
            tokio::select! {
                biased;
                go = fetched.turn.go() => break go,
                r = &mut card => return Err(left(r)),
                () = tokio::time::sleep_until(due) => {
                    if due == until {
                        break Go::Unanswered;
                    }
                    fetched.turn.pass_on();
                }
            }
        };
        Ok(match go {
            Go::Send => Ok(Got::It(fetched)),
            // A server just refused it to another tab: not sent a second time.
            Go::Refused => Err(Error::Rejected(way.plan.id.clone())),
            Go::Unanswered => Ok(Got::Unanswered),
        })
    }
}

/// Longest a tab keeps its copy while others with the same password have no answer yet.
const HELD_AT_MOST: std::time::Duration = std::time::Duration::from_secs(60);

enum Got {
    It(Fetched),
    /// Others sent the same password and no server said whether it is right.
    Unanswered,
}

/// The person left while the program ran.
fn left(r: Reply) -> Unsent {
    match r {
        Reply::Manager(Choice::TypePassword) => Unsent::Type(None),
        _ => Unsent::End,
    }
}
