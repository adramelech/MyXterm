//! The in-pane auth broker (SSH-013) with stored-credential release (VAULT-101) and "Remember this password"
//! (VAULT_R1 §5).
//!
//! [`UiBroker`] implements the engine's [`Broker`]. Every question becomes a [`Card`] sent to the pane over a bounded
//! queue; the pane answers through the card's oneshot. Progress, the server banner, notes, the connected summary, the
//! failure reason and "remembered as credential X" are non-blocking [`Request`]s on the same queue.
//!
//! Release policy (DES-005 B3, VAULT_SESSION_EDITOR_R1 §2, SSH_ENGINE_R1 M2, VAULT_102_R1, VAULT_R1 §5), enforced
//! here on top of the engine's [`Prompt::may_release_stored_secret`] / [`Prompt::may_release_own_secret`] /
//! [`Prompt::may_answer_with_stored_secret`]:
//! - each hop signs in with **its own** credential only: the target with the session's credential, a jump hop with the
//!   credential of that jump host's own saved session ([`JumpCredential`]); the target's secret never goes to a jump
//!   hop and a jump host's never to another hop;
//! - only the client-generated **password** prompt, or a **keyboard-interactive** round that is the attempt's first
//!   question and asks exactly one no-echo question; first attempt, host key already known (a key that replaced a
//!   changed one just before this connection is not: HOST_KEY_REPLACE_R1 M3);
//! - only to the hop the credential was planned for (host, port and user equal) and only inside the credential's
//!   scope, which the vault reads from the keychain record; for a PROD session never an any-host credential;
//! - **at most once per hop per connection**, decided before the vault is read, so a failed read never leads to a
//!   second try;
//! - a login in a password manager goes its own way under the same rules ([`crate::manager`], VAULT-102): fetched only for a
//!   connection a person asked for, never unattended;
//! - a released password the server rejects is marked rejected in the vault ([`Vault::mark_rejected`]) and never
//!   re-sent (by this connection, a reconnect or another session sharing it); the manual card follows, once, with the
//!   reason. A released keyboard-interactive answer the server refuses is never sent to keyboard-interactive again in
//!   this app run ([`clear_kbd_declined`]) and is not marked rejected for the password method, where it may well be
//!   right. Refused at once (no further question in that attempt): the next card says the saved password was refused
//!   and offers "Update the saved password" (unticked: the question is server-chosen). Refused after the user answered
//!   further questions (a mistyped one-time code, #359): ambiguous, so the note never blames the password, nothing is
//!   offered for update, and a sign-in on the same connection with a typed password equal to the stored one lifts
//!   the decline again.
//!
//! "Remember this password" (never ticked by default, PROD included):
//! - offered on a password card, or on a keyboard-interactive card that is the attempt's first question and asks one
//!   no-echo question, for a hop that has a saved session ([`RememberSlot`]) and no usable credential of its own;
//! - the typed answer is held ([`myxterm_vault::remember::Held`]) until that hop's authentication completes; it is
//!   stored only after the server accepted it and the hop reached [`ConnectPhase::Authenticated`], and wiped on
//!   rejection, cancel, failure, or as soon as the same keyboard-interactive attempt asks a second question (a
//!   one-time code is never stored);
//! - the new credential is scoped to exactly that host; the pane is told ([`Request::Remembered`]) so the app assigns
//!   it to the saved session in one write, and a note says where it went or why it couldn't be saved.
//!
//! "Update the saved password" (the password was changed on the server): when a hop's **own** stored password was
//! refused by the server (in this connection, or marked rejected earlier in this run), its next password card says so
//! and offers [`RememberOffer::Update`] instead of "Remember" (ticked, except on PROD). The typed answer is held the
//! same way and, after that hop signed in with it, replaces the secret of the **same** credential
//! ([`Vault::update`]): every session using it gets the new password, nothing new is created, a failed sign-in
//! stores nothing.
//!
//! Secrets typed into cards arrive as [`Secret`]s; nothing in this module formats a secret.

use crate::manager::{ManagerCard, Managers, Ready, Unsent, Way, say};
use crate::replaced::Withheld;
use myxterm_ssh::{
    Answer, AuthOutcome, Broker, ConnectPhase, Connection, Error as SshError, HopLabel, HostKey,
    HostKeyStatus, KeyFileProblem, KnownHosts, MAX_ATTEMPTS, Notice, Prompt, PromptKind,
    PromptKindTag, Secret, Unverified,
};
use myxterm_vault::at_sign_in::Choice;
use myxterm_vault::otp::{NoCode, OtpDestination, OtpRow, Pressed};
use myxterm_vault::queue::Turn;
use myxterm_vault::remember::{Held, HeldUpdate};
use myxterm_vault::{
    CredentialStore, Destination, FetchQueue, PendingRelease, ProviderKind, Release, SecretStore,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

/// Requests queued for the pane at most. Cards are sequential (the engine asks one question at a time), so this
/// only bounds progress and notes from a pane that is not drawing (background tab).
pub const REQUEST_QUEUE: usize = 16;

/// How long a "Remember this password" write may take before the pane is told the store hasn't answered (BUG-019).
/// The write keeps going after that; it is never retried by itself.
pub const STORE_SLOW: std::time::Duration = std::time::Duration::from_secs(15);

/// Stores `held` through `vault` on its own thread and waits for it (call from a blocking context, never the UI
/// thread). After [`STORE_SLOW`] `on_slow` runs once (the pane says the store hasn't answered, e.g. a macOS keychain
/// dialog) and the wait goes on. A panicking store reports an error instead of hanging. Nothing falls back to another
/// store (ADR-0008).
pub fn remember_blocking(
    vault: &Arc<dyn Vault>,
    held: Held,
    slow_after: std::time::Duration,
    on_slow: impl FnOnce(),
) -> Result<(String, String), String> {
    let v = vault.clone();
    store_blocking(move || v.remember(held), slow_after, on_slow)
}

/// [`remember_blocking`] for "Update the saved password": replaces the secret of the held credential in place.
pub fn update_blocking(
    vault: &Arc<dyn Vault>,
    held: HeldUpdate,
    slow_after: std::time::Duration,
    on_slow: impl FnOnce(),
) -> Result<(String, String), String> {
    let v = vault.clone();
    store_blocking(move || v.update(held), slow_after, on_slow)
}

fn store_blocking(
    write: impl FnOnce() -> Result<(String, String), myxterm_vault::Error> + Send + 'static,
    slow_after: std::time::Duration,
    on_slow: impl FnOnce(),
) -> Result<(String, String), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("myxterm-remember".into())
        .spawn(move || {
            let _ = tx.send(write().map_err(|e| e.to_string()));
        })
        .map_err(|e| format!("couldn't start the store task: {e}"))?;
    let lost = || Err("the secret-store task stopped unexpectedly".to_string());
    match rx.recv_timeout(slow_after) {
        Ok(r) => r,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            on_slow();
            rx.recv().unwrap_or_else(|_| lost())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => lost(),
    }
}

/// The note shown while a remembered password's store hasn't answered after [`STORE_SLOW`].
pub fn store_slow_text(store: &str) -> String {
    format!(
        "Saving the password in the {store}: no answer after {} seconds. If the system is showing a keychain dialog, answer it; you're signed in either way, and nothing is saved anywhere else.",
        STORE_SLOW.as_secs()
    )
}

/// Where stored passwords come from and where remembered ones go. Implemented for a locked [`CredentialStore`]; the
/// app adds its own process-wide rejected marks.
pub trait Vault: Send + Sync + 'static {
    /// The user name and secret of a keychain-stored credential for an explicit destination: refused outside the
    /// keychain record's scope, for a credential marked rejected, for a credential whose secret lives in an external
    /// password manager, for an any-host credential to PROD, over an unencrypted channel without the credential's
    /// flag, and for a jump hop or proxy without an exact host entry. Every caller states the destination (there is
    /// no "encrypted, not PROD" default). Runs off the UI thread and off the runtime workers (blocking pool).
    fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release, myxterm_vault::Error>;
    /// A released secret was rejected by the server: no automatic release until it is rotated or confirmed.
    fn mark_rejected(&self, id: &str);
    /// A server accepted a released secret the user was asked about: an imported password is used without asking from
    /// now on (VAULT-103). Blocking; never on a runtime worker. Default: nothing to note.
    fn accepted(&self, id: &str) {
        let _ = id;
    }
    /// "Remember this password": store the held secret as a new credential scoped to exactly its host, after a
    /// successful sign-in. Returns (id, label). Runs on the blocking pool. Default: no store to write to.
    fn remember(&self, held: Held) -> Result<(String, String), myxterm_vault::Error> {
        drop(held);
        Err(myxterm_vault::Error::Unsupported)
    }
    /// "Update the saved password": the held secret replaces the secret of the same credential (same id), after a
    /// successful sign-in with it; its rejected mark is cleared. Never creates a credential. Returns (id, label).
    /// Runs on the blocking pool. Default: no store to write to.
    fn update(&self, held: HeldUpdate) -> Result<(String, String), myxterm_vault::Error> {
        drop(held);
        Err(myxterm_vault::Error::Unsupported)
    }
    /// One code of the person's stored generator `id` for exactly `to` (OTP-001): the vault checks the binding itself.
    /// Runs on the blocking pool. Default: no store.
    fn release_code(
        &self,
        id: &str,
        to: &OtpDestination<'_>,
        now: u64,
        pressed: Pressed,
    ) -> Result<myxterm_vault::Secret, NoCode> {
        let _ = (id, to, now, pressed);
        Err(NoCode::Store(myxterm_vault::Error::Unsupported))
    }
    /// Step 1 for a login whose secret lives in a password manager: every rule for `to`, the program checked, and the
    /// manager not known to be locked. Nothing runs. Blocking pool. Default: no managers.
    ///
    /// `again`: the person asked for it once more after a server refused it: that mark doesn't stop this one release.
    fn prepare_external(
        &self,
        id: &str,
        to: &Destination<'_>,
        again: bool,
    ) -> Result<PendingRelease, myxterm_vault::Error> {
        let _ = (id, to, again);
        Err(myxterm_vault::Error::Unsupported)
    }
    /// Step 2: the one queue of this process.
    fn fetches(&self) -> Option<Arc<FetchQueue>> {
        None
    }
    /// Step 3, right before the secret is sent: everything is read and checked again
    /// ([`CredentialStore::finish_release`]). Blocking pool.
    fn finish_external(
        &self,
        pending: PendingRelease,
        secret: myxterm_vault::Secret,
    ) -> Result<Release, myxterm_vault::Error> {
        drop((pending, secret));
        Err(myxterm_vault::Error::Unsupported)
    }
    /// A server accepted the password of a login that is in a password manager: an earlier refusal says nothing any more.
    /// Memory only.
    fn lift_rejected(&self, id: &str) {
        let _ = id;
    }
    /// The store's name for messages ("macOS Keychain").
    fn store_name(&self) -> String {
        "system keychain".into()
    }
}

impl<S: SecretStore + 'static> Vault for Mutex<CredentialStore<S>> {
    fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release, myxterm_vault::Error> {
        let store = self.lock().unwrap_or_else(|p| p.into_inner());
        release_stored_to(&store, id, to)
    }

    fn mark_rejected(&self, id: &str) {
        self.lock()
            .unwrap_or_else(|p| p.into_inner())
            .mark_rejected(id);
    }

    fn accepted(&self, id: &str) {
        let _ = (self.lock().unwrap_or_else(|p| p.into_inner())).accepted(id);
    }

    fn remember(&self, held: Held) -> Result<(String, String), myxterm_vault::Error> {
        held.store(&mut self.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn update(&self, held: HeldUpdate) -> Result<(String, String), myxterm_vault::Error> {
        held.store(&mut self.lock().unwrap_or_else(|p| p.into_inner()))
    }

    fn prepare_external(
        &self,
        id: &str,
        to: &Destination<'_>,
        again: bool,
    ) -> Result<PendingRelease, myxterm_vault::Error> {
        prepare_external_in(
            &self.lock().unwrap_or_else(|p| p.into_inner()),
            id,
            to,
            again,
        )
    }

    fn fetches(&self) -> Option<Arc<FetchQueue>> {
        Some((self.lock().unwrap_or_else(|p| p.into_inner())).fetch_queue())
    }

    fn finish_external(
        &self,
        pending: PendingRelease,
        secret: myxterm_vault::Secret,
    ) -> Result<Release, myxterm_vault::Error> {
        (self.lock().unwrap_or_else(|p| p.into_inner())).finish_release(pending, secret)
    }

    fn lift_rejected(&self, id: &str) {
        self.lock().unwrap_or_else(|p| p.into_inner()).confirm(id);
    }
}

/// [`Vault::prepare_external`] on `store`.
pub fn prepare_external_in<S: SecretStore>(
    store: &CredentialStore<S>,
    id: &str,
    to: &Destination<'_>,
    again: bool,
) -> Result<PendingRelease, myxterm_vault::Error> {
    let pending = match again {
        true => store.prepare_release_again(id, to)?,
        false => store.prepare_release_to(id, to)?,
    };
    store.ready(&pending)?;
    Ok(pending)
}

/// [`CredentialStore::release_for_host`] for keychain-stored credentials only: an external source (index hint or
/// keychain record) is refused before any provider could run. The destination is explicit (PROD, encryption, exact
/// scope for a jump hop or proxy).
pub fn release_stored_to<S: SecretStore>(
    store: &CredentialStore<S>,
    id: &str,
    to: &Destination<'_>,
) -> Result<Release, myxterm_vault::Error> {
    let external = store.get(id).and_then(|e| e.provider);
    let external = match external {
        Some(p) => Some(p),
        None => store.details(id)?.source.map(|s| s.kind()),
    };
    if let Some(p) = external {
        return Err(myxterm_vault::Error::Invalid(format!(
            "the secret comes from {}; using it at sign-in is not enabled yet",
            p.name()
        )));
    }
    store.release_to(id, to)
}

/// Whether the saved session a login was read from still leads to the same place and still names that login. It can be
/// edited while a sign-in is under way, and "Change password" keeps the login's id: without this look the old server got
/// the new server's password (GHSA-46cm-f6wh-mw2h). Asked on a blocking thread, right before a secret is used.
#[derive(Clone, Default)]
pub struct Still(Option<Arc<dyn Fn() -> bool + Send + Sync>>);

impl Still {
    pub fn new(holds: impl Fn() -> bool + Send + Sync + 'static) -> Still {
        Still(Some(Arc::new(holds)))
    }

    /// True for a login of no saved session.
    pub fn holds(&self) -> bool {
        self.0.as_ref().is_none_or(|f| f())
    }
}

impl std::fmt::Debug for Still {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Still")
    }
}

/// Not part of what a plan says: two plans for the same login are equal.
impl PartialEq for Still {
    fn eq(&self, _: &Still) -> bool {
        true
    }
}
impl Eq for Still {}

pub(crate) fn stale_text(label: &str) -> String {
    format!(
        "\"{label}\" wasn't sent: the saved session was changed or deleted after this sign-in began. Type the password, or open the session again."
    )
}

pub(crate) fn stale_update_text(label: &str) -> String {
    format!(
        "The saved password \"{label}\" wasn't replaced: the saved session was changed or deleted after this sign-in began."
    )
}

pub(crate) fn other_user_text(label: &str, of: &str, user: &str) -> String {
    format!("\"{label}\" is for user {of}; this sign-in is for {user}.")
}

/// The credential a session signs in with, read before connecting (no secret).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialPlan {
    pub id: String,
    pub label: String,
    /// The credential's user name from the keychain record. A release goes only to a hop with this user.
    pub username: Option<String>,
    /// Ask in the pane before each release (the app-level presence gate; Touch ID is not wired yet).
    pub require_presence: bool,
    /// Imported from another program, and no server has accepted it yet (VAULT-103): the card says so.
    pub unproven: bool,
    /// The secret lives in a password manager: fetched only as [`SignIn::managers`] says (VAULT-102).
    pub external: Option<ProviderKind>,
    pub still: Still,
}

/// A jump host's own credential: the one of the saved session for exactly this host, port and user. Released only if
/// the credential lists this host exactly (no wildcard), so an edited sessions file can't route a broad credential to
/// a new jump host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpCredential {
    /// Which hop it is ([`HopLabel::index`]): two jump hosts on two networks may share an address.
    pub hop: usize,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub plan: CredentialPlan,
    /// That jump host's own session is PROD (the PROD rules apply to its hop even when the target isn't).
    pub prod: bool,
}

impl JumpCredential {
    fn matches(&self, hop: &HopLabel) -> bool {
        !hop.is_target()
            && self.hop == hop.index
            && self.host == hop.host
            && self.port == hop.port
            && self.user == hop.user
    }
}

/// A hop whose password may be remembered: it has a saved session the new credential is assigned to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RememberSlot {
    /// Which hop it is ([`HopLabel::index`]); the target is the last one.
    pub hop: usize,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Saved session id.
    pub session: String,
    /// Where that session led when the slot was made. Opaque here: it comes back in [`Request::Remembered`], so the app
    /// never puts the password under a session that was changed to another machine meanwhile.
    pub made_for: String,
    /// The connection's target, not one of its jump hosts: the same address may be both on two networks.
    pub target: bool,
}

impl RememberSlot {
    fn matches(&self, hop: &HopLabel) -> bool {
        self.target == hop.is_target()
            && self.hop == hop.index
            && self.host == hop.host
            && self.port == hop.port
            && self.user == hop.user
    }
}

/// Everything a connection's sign-in may use, decided before connecting (no secret).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignIn {
    /// The target's credential (the session's own).
    pub target: Option<CredentialPlan>,
    /// Jump hops' own credentials.
    pub jumps: Vec<JumpCredential>,
    /// Hops with a saved session, for "Remember this password".
    pub remember: Vec<RememberSlot>,
    /// One-time codes set up for hops with a saved session (no seed here). Offered on a card, never sent by itself.
    pub codes: Vec<OtpRow>,
    /// The target has no credential, but another saved session has one for the same computer, way and account (issue #539).
    /// Only named on the target's card: nothing of it is read or sent before the person presses its button.
    pub offered: Option<OfferedLogin>,
    /// The session is PROD: no any-host credential is released.
    pub prod: bool,
    /// The target is a saved session that asks who signs in on every connect: nothing of it is remembered.
    pub asks: bool,
    /// Whether logins in a password manager may be fetched for this connection. Never, unless the caller says so.
    pub managers: Managers,
}

impl SignIn {
    /// Why the target's card has no "Remember this password".
    pub(crate) fn not_remembered(&self) -> String {
        if self.asks {
            "This session asks for its credentials on every connect, so its password isn't remembered.".into()
        } else {
            "Save this connection as a session to remember its password.".into()
        }
    }
}

/// See [`SignIn::offered`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfferedLogin {
    pub plan: CredentialPlan,
    /// The name of the session whose login it is.
    pub from: String,
    /// This computer is a PROD session's, this one's or another's: after the press [`Ask::ConfirmRelease`] asks once more.
    pub prod: bool,
}

/// What a card asks.
#[derive(Debug)]
pub enum Ask {
    /// An engine prompt: host key (first use), password, key passphrase or keyboard-interactive.
    Ssh(Box<Prompt>),
    /// "Send the stored password of `credential` to `hop`?" (credentials that require presence).
    ConfirmRelease {
        hop: HopLabel,
        credential: String,
        /// [`CredentialPlan::unproven`].
        unproven: bool,
        /// It is another session's, and becomes this session's own once the server took it: part of what is agreed to.
        becomes_own: bool,
    },
    /// A password from a password manager, whatever state that is in (VAULT-102). Answered with [`Reply::Manager`] or
    /// [`Reply::DatabasePassword`]. The next state comes as a new card and this one is dead then.
    Manager(Box<ManagerCard>),
    /// The password prompt of the system OpenSSH engine (askpass, [`crate::system`]): the target's `password`
    /// method. Answered with [`Answer::Secret`]; Cancel sends the question back to the terminal.
    SystemPassword { hop: HopLabel },
    /// Files as root (SFTP-101): sudo's question on `hop`, the tab's target. Only ever a typed answer
    /// ([`Answer::Secret`]): no stored password, no code, nothing remembered (SUDO_FILES_R1 M3).
    Sudo {
        hop: HopLabel,
        question: myxterm_files::root::SudoQuestion,
    },
    /// PROD: "a program on `hop` wants to open a window: start MyXterm's X server?" (SSH-018). Answered with
    /// [`Reply::Confirm`]; asked at most once per connection.
    StartXServer {
        hop: HopLabel,
        /// Full instead of Limited.
        full: bool,
    },
    /// "Send the stored password of `credential` to the proxy?" (SSH-010; credentials that require presence). The
    /// proxy sign-in (SOCKS5 user/password, HTTP Basic) is not encrypted.
    ConfirmProxyRelease {
        /// `socks5 host:port` or `http host:port`.
        proxy: String,
        user: String,
        credential: String,
    },
}

/// The stored credential a session's proxy signs in with (SSH-010), read before connecting (no secret).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyCredential {
    pub plan: CredentialPlan,
    /// The credential lists hosts it may be sent to. An unscoped credential ("any host") is never sent to a proxy:
    /// a session file could otherwise name any proxy host and receive it in clear text (SSH_PROXIES_R1 B6).
    pub scoped: bool,
    /// The credential is a login password. A key passphrase is never sent to a proxy (SSH_PROXIES_R2 N1).
    pub password: bool,
}

/// "Remember this password" on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RememberOffer {
    /// Not applicable to this card (host key, passphrase, a multi-question round, ...).
    None,
    /// Show the checkbox, unticked. `label` is the credential name it would get, `store` where it would go.
    Offered { label: String, store: String },
    /// Show this line instead (ours, never server text): why it can't be remembered here.
    Unavailable(String),
    /// The server refused this hop's own stored password: "Update the saved password" replaces the secret of
    /// `credential` (shown as `label`, in `store`) after a successful sign-in with the typed one. `ticked`: how the
    /// box starts ([`myxterm_vault::remember::update_ticked`]).
    Update {
        credential: String,
        label: String,
        store: String,
        ticked: bool,
    },
}

impl RememberOffer {
    /// Whether the card shows a checkbox (Remember or Update).
    pub fn has_checkbox(&self) -> bool {
        matches!(
            self,
            RememberOffer::Offered { .. } | RememberOffer::Update { .. }
        )
    }
}

/// The buttons a card gets on a hop with a one-time code set up (OTP_STORE_R1 M3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeOffer {
    /// "Fill code" and whom it goes to (`user@host`); `None` when only the saved password is offered.
    pub target: String,
    /// The next unused code exists from this Unix time on; `None` = now.
    pub available_at: Option<u64>,
    /// The saved password (its label) that wasn't sent by itself, because this question may be for the code: the card
    /// offers it too.
    pub saved: Option<String>,
}

/// The button for another session's login (issue #539): its name and that session's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginOffer {
    pub label: String,
    pub from: String,
    /// [`CredentialPlan::unproven`]: the card says so before the press, which is the only question asked.
    pub unproven: bool,
}

impl LoginOffer {
    pub(crate) fn of(o: &OfferedLogin) -> LoginOffer {
        LoginOffer {
            label: o.plan.label.clone(),
            from: o.from.clone(),
            unproven: o.plan.unproven,
        }
    }
}

/// The pane's answer to a card.
#[derive(Debug)]
pub enum Reply {
    /// "Fill code" was pressed: the broker takes the code from the vault for the very question this card asks, and
    /// sends it. The code never passes through the pane.
    FillCode(Pressed),
    /// "Send saved password" was pressed ([`CodeOffer::saved`]).
    SendSaved,
    /// "Use ..." was pressed ([`Card::login`]). `always`: with "Remember this password" ticked, so the session gets this
    /// login once the server accepted it; no second one is stored.
    UseOffered {
        always: bool,
    },
    Answer(Answer),
    /// The answer, with "Remember this password" (or "Update the saved password") ticked: stored after a successful
    /// sign-in on this hop.
    AnswerAndRemember(Answer),
    /// Host key, first use: connect and append the key to known_hosts once the key exchange is verified.
    TrustAndSave,
    /// For [`Ask::ConfirmRelease`].
    Confirm(bool),
    /// For [`Ask::Manager`]: one of its state's choices.
    Manager(Choice),
    /// For [`Ask::Manager`]: the typed password of the KeePassXC database.
    DatabasePassword(Secret),
    /// For [`Ask::Manager`]: the pasted session key of Bitwarden.
    SessionKey(Secret),
}

/// A question waiting for the user. Dropping it answers Cancel.
#[derive(Debug)]
pub struct Card {
    pub ask: Ask,
    /// Why this card is shown, when the reason matters ("the stored password was rejected", "host key trusted just
    /// now, so the stored password wasn't sent", ...). Ours, never server text.
    pub note: Option<String>,
    /// Whether the card offers "Remember this password".
    pub remember: RememberOffer,
    /// Whether the card offers a stored one-time code.
    pub code: Option<CodeOffer>,
    /// The login of another session for the same computer and account, by name (issue #539).
    pub login: Option<LoginOffer>,
    pub(crate) reply: oneshot::Sender<Reply>,
}

impl Card {
    pub fn answer(self, reply: Reply) {
        let _ = self.reply.send(reply);
    }

    /// Test and UI helper: whether the broker still waits for this card.
    pub fn is_live(&self) -> bool {
        !self.reply.is_closed()
    }

    /// UI tests only: a card as the broker would send it, and the receiving end of the pane's answer.
    #[cfg(feature = "test-cards")]
    pub fn for_test(
        ask: Ask,
        note: Option<String>,
        remember: RememberOffer,
    ) -> (Card, oneshot::Receiver<Reply>) {
        let (reply, rx) = oneshot::channel();
        (
            Card {
                ask,
                note,
                remember,
                code: None,
                login: None,
                reply,
            },
            rx,
        )
    }

    /// UI tests only: this card with a one-time code offer.
    #[cfg(feature = "test-cards")]
    pub fn with_code(mut self, code: CodeOffer) -> Card {
        self.code = Some(code);
        self
    }

    /// UI tests only: this card with another session's login.
    #[cfg(feature = "test-cards")]
    pub fn with_login(mut self, login: LoginOffer) -> Card {
        self.login = Some(login);
        self
    }
}

/// Connection progress, for the pane's progress line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Connecting,
    /// Key exchange and host-key verification.
    KeyExchange,
    /// Host key verified; signing in.
    Authenticating,
    /// The agent signs with this key and may be waiting for a touch or a confirmation.
    AgentSigning {
        fingerprint: String,
    },
    Authenticated,
    OpeningShell,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteLevel {
    Info,
    Warn,
}

/// What a note's button does, when it has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteAction {
    /// macOS: XQuartz is installed but not running (SSH-018): start it (`open -a XQuartz`).
    StartXQuartz,
    /// macOS and Windows: no X server is installed or answering. The pane shows its own offer instead of this note,
    /// once per session and app run.
    GetXServer,
    /// The tab reconnected by itself and left something out that needs a person: connect it again by hand.
    Reconnect,
    /// The account seems to have no terminal (BUG-313): open its files, on a connection that asks for none.
    OpenFiles,
    /// The note names the command that makes the session root: its row has the button for the saved password (AUTO-107).
    RootPassword,
}

/// A non-blocking line for the pane (dismissible). Never contains a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub level: NoteLevel,
    pub text: String,
    pub action: Option<NoteAction>,
}

/// One hop of an established connection, for the identity strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopSummary {
    pub label: HopLabel,
    pub algorithm: String,
    pub fingerprint: String,
    /// True when known_hosts vouched for the key (recorded, or certified by an authority in it); false when the user
    /// trusted it on this connection, or replaced the host's changed key by it just before.
    pub known: bool,
    /// The host was trusted through its certificate, although its own known_hosts line or the certificate's name gives
    /// reason to hold stored secrets back: the reason.
    pub certificate_hold: Option<String>,
    pub method: &'static str,
    /// Legacy algorithms this hop actually used (#346), in words: "key exchange diffie-hellman-group14-sha1".
    pub legacy: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    /// Nearest hop first; the target is last.
    pub hops: Vec<HopSummary>,
}

/// Host-key hard stops: always refused before any credential is sent. Disconnect is the default action; only a changed
/// key can be replaced, and only the very key the failed handshake presented (UI_SPEC §5, §11; HOST_KEY_REPLACE_R1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HardStop {
    Changed {
        expected: String,
        /// Type of the recorded key (`ssh-ed25519`).
        algorithm: String,
        got: String,
        line: usize,
        /// The presented key itself, for [`myxterm_ssh::KnownHosts::replace`]. `None`: no way to replace it (pinned
        /// connections never carry it: the engine decides, not the UI).
        presented: Option<Box<HostKey>>,
        /// The certificate the server presented for it, and why that doesn't count.
        certificate: Option<Box<myxterm_ssh::CertProblem>>,
        /// The known_hosts files this connection consulted, the one MyXterm writes first.
        files: Vec<PathBuf>,
    },
    Revoked {
        fingerprint: String,
    },
    Unverifiable {
        got: String,
        line: usize,
        reason: String,
    },
    Unsupported {
        fingerprint: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    HostKey {
        hop: HopLabel,
        stop: HardStop,
    },
    /// Any other failure: the engine's text (it names the hop) and its kind.
    Other {
        message: String,
        kind: myxterm_ssh::ErrorKind,
        /// It never reached a server ([`myxterm_ssh::Error::unreachable`]): the only failure automatic reconnect
        /// tries again (issue #327).
        unreachable: bool,
        /// Unattended, the SSH agent held a signature: it is asking someone ([`myxterm_ssh::Error::AgentWaiting`];
        /// issue #327, Fable recheck R2).
        agent_waiting: bool,
    },
}

impl Failure {
    pub fn from_error(e: &SshError) -> Failure {
        let host_key = |hop: &HopLabel, stop| Failure::HostKey {
            hop: hop.clone(),
            stop,
        };
        match e {
            SshError::HostKeyChanged {
                hop,
                expected,
                algorithm,
                got,
                line,
                presented,
                certificate,
            } => host_key(
                hop,
                HardStop::Changed {
                    expected: expected.clone(),
                    algorithm: algorithm.clone(),
                    got: got.clone(),
                    line: *line,
                    presented: presented.clone(),
                    certificate: certificate.clone(),
                    files: Vec::new(),
                },
            ),
            SshError::HostKeyRevoked { hop, fingerprint } => host_key(
                hop,
                HardStop::Revoked {
                    fingerprint: fingerprint.clone(),
                },
            ),
            SshError::HostKeyUnverifiable {
                hop,
                got,
                line,
                reason,
            } => host_key(
                hop,
                HardStop::Unverifiable {
                    got: got.clone(),
                    line: *line,
                    reason: reason.clone(),
                },
            ),
            SshError::HostKeyUnsupported {
                hop,
                fingerprint,
                reason,
            } => host_key(
                hop,
                HardStop::Unsupported {
                    fingerprint: fingerprint.clone(),
                    reason: reason.clone(),
                },
            ),
            other => Failure::Other {
                message: other.to_string(),
                kind: other.kind(),
                unreachable: other.unreachable(),
                agent_waiting: matches!(other, SshError::AgentWaiting { .. }),
            },
        }
    }
}

#[derive(Debug)]
pub enum Request {
    Card(Card),
    /// The record this connection attempt is written into (SSH-002). The first request of an attempt on the built-in
    /// engine; system OpenSSH has none.
    Timeline(myxterm_ssh::timeline::Recorder),
    Progress {
        hop: HopLabel,
        step: Step,
    },
    /// The pre-authentication banner: server-chosen, shown under a "from the server, unverified" label.
    Banner {
        hop: HopLabel,
        text: Unverified,
    },
    Note(Note),
    /// Nobody waits for the card with this broker's last sudo question any more ([`Ask::Sudo`]: sudo gave up, or Files
    /// was closed): a card that isn't live leaves the pane.
    CardGone,
    /// The server wants to use a key of the forwarded agent (SSH-017). Beside the terminal: it takes no keyboard.
    Agent(crate::agent_use::AgentCard),
    /// The plate or the list of uses changed, or a question nobody waits for any more has to go.
    AgentChanged(crate::agent_use::AgentSeat),
    /// The system's ssh forwards the whole agent, for this session or by the person's own ssh config (`ssh -G`).
    AgentBySystem,
    Connected(Connected),
    Failed(Failure),
    /// The tab's port forwards and their states (issue #335), whole list each time something changes.
    Forwards(crate::forwards::Forwards),
    /// An unattended attempt (issue #327) reached something that needs a person: a host key to confirm, a
    /// password, a passphrase or a code. Nothing was shown and nothing was answered; the attempt is cancelled. Sent
    /// once, before the attempt's [`Request::Failed`].
    NeedsUser(PromptKindTag),
    /// System OpenSSH: OpenSSH confirmed that the pane's connection is signed in (its ControlMaster is up). The
    /// built-in engine says this with [`Request::Connected`]. Sent once.
    SignedIn,
    /// "Remember this password" stored the hop's password as credential `credential` (already in the OS store):
    /// assign it to saved session `session` (one write of the sessions file, which never holds a secret), if that session
    /// still leads where [`RememberSlot::made_for`] says.
    Remembered {
        hop: HopLabel,
        session: String,
        made_for: String,
        credential: String,
        label: String,
    },
}

/// The hop a stored credential may be released to: the session's own target.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Scope {
    host: String,
    port: u16,
    user: String,
}

/// A released secret whose outcome is pending.
pub(crate) struct InFlight {
    hop: usize,
    kind: PromptKindTag,
    id: String,
    label: String,
    /// The user was asked before it was sent ([`CredentialPlan::require_presence`]): maybe an imported password whose
    /// first success the vault wants to know about.
    asked: bool,
    /// Keyboard-interactive: questions the user answered after the release in the same attempt.
    answered_after: u32,
    /// Keyboard-interactive: a copy of the released answer, kept until the outcome so an ambiguous failure can be
    /// compared with what the user types next ([`Probe`]). Zeroized on drop. Never of a password manager's.
    kept: Option<Secret>,
    /// It came from a password manager: which, and this tab's place among those that got the same password.
    manager: Option<(ProviderKind, Turn)>,
    /// The person asked for it again after a refusal: accepted now, that refusal says nothing any more.
    again: bool,
}

impl InFlight {
    pub(crate) fn from_manager(way: &Way<'_>, again: bool, turn: Turn) -> InFlight {
        InFlight {
            hop: way.hop.index,
            kind: way.tag,
            id: way.plan.id.clone(),
            label: way.plan.label.clone(),
            asked: way.plan.require_presence,
            answered_after: 0,
            kept: None,
            manager: Some((way.kind, turn.sent())),
            again,
        }
    }
}

/// A stored password whose keyboard-interactive release failed ambiguously on this connection (further questions
/// were answered, e.g. a one-time code was mistyped). If the user then signs in on the same hop with a typed password
/// equal to it, the password was right: the decline is lifted.
struct Probe {
    hop: usize,
    id: String,
    label: String,
    secret: Secret,
    /// The latest typed password-like answer on this hop equals `secret`.
    matched: bool,
}

/// Why a credential no longer answers keyboard-interactive questions in this app run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decline {
    /// The server refused it at the first question, with nothing else asked: most likely changed on the server.
    Refused,
    /// The sign-in failed after further questions were answered: the server doesn't say which answer was wrong.
    Ambiguous,
}

/// What a held typed secret becomes once its hop signed in.
enum Keep {
    /// "Remember this password": a new credential, assigned to saved session `session`.
    New {
        session: String,
        made_for: String,
        held: Held,
    },
    /// "Update the saved password": the new secret of the hop's own credential.
    Update(HeldUpdate, Still),
    /// The offered login ([`SignIn::offered`]) becomes the session's own. Nothing is stored.
    Assign {
        session: String,
        made_for: String,
        credential: String,
        label: String,
        still: Still,
    },
}

/// A typed secret held for "Remember this password" until its hop finishes signing in.
struct Remembering {
    hop: usize,
    kind: PromptKindTag,
    accepted: bool,
    keep: Keep,
}

/// Sentences about a hop's certificates kept for the next card: more than a session can choose is the server's or an
/// agent's flood.
const MAX_CERTIFICATE_LINES: usize = 4;

/// A host key to save once the key exchange with it is verified.
struct PendingSave {
    hop: HopLabel,
    key: HostKey,
    /// The card said that known_hosts expects a certificate here, and the person saved the plain key all the same.
    under_authority: bool,
}

#[derive(Default)]
struct State {
    /// Hops whose one release of this connection has been decided (made or attempted).
    released: HashSet<usize>,
    /// The person pressed the button of [`SignIn::offered`]: from now on it is the target's credential here.
    took_offered: bool,
    /// With "Remember this password" ticked: the login becomes the session's.
    took_always: bool,
    in_flight: Option<InFlight>,
    /// Hops on which the server rejected a released secret (label for the manual card's note).
    stored_rejected: HashMap<usize, String>,
    /// Hops whose own credential couldn't be used on this connection (rejected, refused by the vault): the card
    /// may offer to remember a new one.
    replaceable: HashSet<usize>,
    /// Hops whose own stored password a server refused (now, or marked rejected earlier in this run): the card offers
    /// "Update the saved password" for that credential instead.
    refused: HashSet<usize>,
    /// Keyboard-interactive questions (cards or releases) seen per (hop, attempt).
    kbd_seen: HashMap<(usize, u32), u32>,
    remembering: Option<Remembering>,
    probe: Option<Probe>,
    /// Host keys to append once their hop's key exchange is verified ("Trust and save").
    pending_save: Vec<PendingSave>,
    /// Per hop, why a stored secret doesn't follow its (good) host certificate.
    certificate_held: HashMap<usize, String>,
    /// Per hop, what happened to its user certificates, until a card or a note said it.
    certificates: HashMap<usize, Vec<String>>,
    /// Configured key files of a hop that couldn't be used (name, problem), shown with that hop's next password or
    /// keyboard-interactive question (BUG-056).
    key_files_unavailable: HashMap<usize, Vec<(String, KeyFileProblem)>>,
    /// Unattended broker: the first question it refused to ask.
    refusal: Option<Refusal>,
    /// A card that asks for a credential (password, passphrase, keyboard-interactive, "send the stored password?")
    /// went to the pane.
    asked_for_credentials: bool,
    /// Hops a person's answer was sent to (a password, keyboard-interactive answers, "send the stored password: yes"):
    /// what ends the holds after a replaced host key (HOST_KEY_REPLACE_R2 MF1, R3 N1).
    answered: HashSet<usize>,
    /// Per hop with a login in a password manager, what was settled before connecting.
    settled: HashMap<usize, Ready>,
    /// Hops whose person chose to type the password instead of asking the manager.
    typed_instead: HashSet<usize>,
    /// A manager is being asked, since when.
    fetching: Option<(ProviderKind, std::time::Instant)>,
    /// The connection waited this long for a manager last.
    waited: Option<(ProviderKind, std::time::Duration)>,
    /// Stored one-time codes sent per hop: how many, and in which attempt the last one.
    codes: HashMap<usize, (u32, u32)>,
}

/// What an unattended broker ([`UiBroker::unattended`]) refused to ask, so the owner can say what the user must do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A host key that isn't trusted yet (first use).
    HostKey,
    /// A password, passphrase, keyboard-interactive question (an MFA code) or "send the stored password?".
    SignIn,
}

/// The broker of one connection attempt. Build a new one per connection: the once-per-connection rule lives here.
pub struct UiBroker {
    tx: mpsc::Sender<Request>,
    scope: Scope,
    plan: SignIn,
    vault: Option<Arc<dyn Vault>>,
    save_file: Option<PathBuf>,
    /// The known_hosts files the connection consults, for a changed key's card.
    known_hosts: Vec<PathBuf>,
    /// The session allows legacy algorithms on its target (#346): the connected note says whether they were needed.
    legacy_allowed: bool,
    /// Nobody is there to answer (a standalone tunnel's automatic attempt, TUN-004): no card is ever queued.
    unattended: bool,
    /// Nobody is at the pane (an automatic reconnect, issue #327; set by [`crate::Target::unattended`]): never a
    /// card, never a stored secret; the pane is told with [`Request::NeedsUser`].
    nobody_at_pane: bool,
    /// Somebody took that pane back since (check P2): sudo may ask there. Of no other use.
    came: std::sync::atomic::AtomicBool,
    state: Mutex<State>,
}

impl std::fmt::Debug for UiBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiBroker")
            .field("scope", &self.scope)
            .field("credential", &self.plan.target.as_ref().map(|c| &c.id))
            .finish_non_exhaustive()
    }
}

/// How a hop's credential is planned: the target's, or a jump host's own.
struct Planned<'a> {
    plan: &'a CredentialPlan,
    scope: Scope,
    prod: bool,
}

impl UiBroker {
    /// A broker for one connection to `target`, signing in with `credential` from `vault` if given. Returns the
    /// receiving end of the pane's queue.
    pub fn new(
        target: &crate::Target,
        credential: Option<CredentialPlan>,
        vault: Option<Arc<dyn Vault>>,
    ) -> (Arc<UiBroker>, mpsc::Receiver<Request>) {
        Self::with_sign_in(
            target,
            SignIn {
                target: credential,
                ..SignIn::default()
            },
            vault,
        )
    }

    /// A broker for one connection with every hop's credential and the hops whose password may be remembered.
    pub fn with_sign_in(
        target: &crate::Target,
        plan: SignIn,
        vault: Option<Arc<dyn Vault>>,
    ) -> (Arc<UiBroker>, mpsc::Receiver<Request>) {
        let (b, rx) = Self::build(target, plan, vault, false);
        (Arc::new(b), rx)
    }

    fn build(
        target: &crate::Target,
        plan: SignIn,
        vault: Option<Arc<dyn Vault>>,
        unattended: bool,
    ) -> (UiBroker, mpsc::Receiver<Request>) {
        let (tx, rx) = mpsc::channel(REQUEST_QUEUE);
        // Unattended: no stored secret is ever released (Fable M5), so no plan is kept at all.
        let mut plan = if target.unattended {
            SignIn::default()
        } else {
            plan
        };
        if unattended {
            // A code needs a person's press (OTP_STORE_R1 M7): nothing to offer, nothing to look up. So does another
            // session's login.
            plan.codes.clear();
            plan.managers = Managers::Never;
            plan.offered = None;
        }
        let broker = UiBroker {
            tx,
            scope: Scope {
                host: target.hop.host.clone(),
                port: target.hop.port,
                user: target.hop.user.clone(),
            },
            plan,
            vault,
            save_file: target.save_file().cloned(),
            known_hosts: target.known_hosts.clone(),
            legacy_allowed: target.legacy.any(),
            unattended,
            nobody_at_pane: target.unattended,
            came: Default::default(),
            state: Mutex::new(State::default()),
        };
        (broker, rx)
    }

    /// [`UiBroker::with_sign_in`] for an attempt nobody started by hand (a standalone tunnel's autostart or
    /// reconnect, TUN-004; Fable TUNNELS_SIGN_IN M1): every question (host key, password, passphrase,
    /// keyboard-interactive, "send the stored password?") is answered Cancel at once, without anything being queued
    /// for a pane, so a credential that asks before each release is never released and nothing waits for a user.
    /// Stored credentials released without a question, keys and the agent still sign in. [`UiBroker::refusal`] says
    /// what was refused. The receiver carries progress and notes only.
    pub fn unattended(
        target: &crate::Target,
        plan: SignIn,
        vault: Option<Arc<dyn Vault>>,
    ) -> (Arc<UiBroker>, mpsc::Receiver<Request>) {
        let (b, rx) = Self::build(target, plan, vault, true);
        (Arc::new(b), rx)
    }

    /// Unattended broker: the first question it refused to ask (`None`: it asked none).
    pub fn refusal(&self) -> Option<Refusal> {
        self.state().refusal
    }

    /// A card asking for a credential (anything but a host key) went to the pane on this connection.
    pub fn asked_for_credentials(&self) -> bool {
        self.state().asked_for_credentials
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Resolves when the pane is gone (its queue receiver dropped): the connect attempt is abandoned.
    pub async fn pane_closed(&self) {
        self.tx.closed().await
    }

    fn send(&self, r: Request) {
        // Non-blocking: progress and notes are dropped if a background pane let the queue fill.
        let _ = self.tx.try_send(r);
    }

    /// The attempt that starts now is written into `rec`.
    pub(crate) fn timeline(&self, rec: &myxterm_ssh::timeline::Recorder) {
        self.send(Request::Timeline(rec.clone()));
    }

    /// Shows the question in this pane; `false`: the pane is gone.
    pub(crate) async fn agent_card(&self, card: crate::agent_use::AgentCard) -> bool {
        self.tx.send(Request::Agent(card)).await.is_ok()
    }

    pub(crate) fn agent_changed(&self, seat: crate::agent_use::AgentSeat) {
        self.send(Request::AgentChanged(seat));
    }

    /// The tab's forwards changed state (issue #335).
    pub fn forwards(&self, status: crate::forwards::Forwards) {
        self.send(Request::Forwards(status));
    }

    pub fn note(&self, level: NoteLevel, text: impl Into<String>) {
        self.note_with(level, text, None);
    }

    /// A note with a button.
    pub fn note_with(&self, level: NoteLevel, text: impl Into<String>, action: Option<NoteAction>) {
        self.send(Request::Note(Note {
            level,
            text: text.into(),
            action,
        }));
    }

    pub fn progress(&self, hop: HopLabel, step: Step) {
        self.send(Request::Progress { hop, step });
    }

    /// The engine connected with this broker's sign-in; reports the hops for the identity strip.
    pub fn connected(&self, conn: &Connection) {
        if !self.unattended && !self.nobody_at_pane {
            crate::replaced::connected(conn.hops(), &self.state().answered);
        }
        self.connected_shared(conn);
    }

    /// [`UiBroker::connected`] for a tab on another tab's connection: this broker signed nothing in, so a replaced
    /// host key's holds don't end here (HOST_KEY_REPLACE_R2 MF1).
    pub(crate) fn connected_shared(&self, conn: &Connection) {
        let hops = conn
            .hops()
            .iter()
            .map(|h| HopSummary {
                label: h.label.clone(),
                algorithm: h.host_key.algorithm(),
                fingerprint: h.host_key.fingerprint(),
                known: h.host_key_status.known_host(),
                certificate_hold: h
                    .host_certificate
                    .as_ref()
                    .and_then(|c| c.hold.as_ref())
                    .map(ToString::to_string),
                method: h.authenticated_with,
                legacy: h.legacy_used.clone(),
            })
            .collect::<Vec<_>>();
        if let Some(text) = legacy_note(self.legacy_allowed, hops.last().map(|h| &h.legacy[..])) {
            self.note(NoteLevel::Warn, text);
        }
        for h in conn.hops() {
            if let Some(c) = &h.host_certificate
                && let Some(hold) = &c.hold
            {
                self.note(
                    NoteLevel::Warn,
                    format!(
                        "{} was trusted through its {c}, but {hold}. No stored password or code is sent to it.",
                        h.label.host
                    ),
                );
            }
        }
        self.send(Request::Connected(Connected { hops }));
    }

    /// Nobody typed anything for the target since its changed host key was replaced, and this is the first connection
    /// to it (HOST_KEY_REPLACE_R1 M3, R2 MF2): the session's remote command, X11 and remote forwards wait. Ask before
    /// [`UiBroker::connected`], which ends the first use.
    pub(crate) fn withholds_acts(&self, conn: &Connection) -> Withheld {
        let held = conn.hops().last().is_some_and(|h| {
            h.host_key_status.just_replaced()
                && !self.state().answered.contains(&h.label.index)
                && !crate::replaced::used(&h.label.host, h.label.port)
        });
        match held {
            false => Withheld::No,
            true if self.unattended || self.nobody_at_pane => Withheld::NobodyHere,
            true => Withheld::UntilReconnect,
        }
    }

    /// If acts are withheld, says why `what` (a sentence start) is, and what does it (`again`) when that is true; returns
    /// what it said.
    pub(crate) fn note_withheld(&self, held: Withheld, what: &str, again: &str) -> Option<String> {
        let why = "this host's key was replaced just now";
        let text = match held {
            Withheld::No => return None,
            Withheld::UntilReconnect => format!("{what}: {why}. {again}"),
            Withheld::NobodyHere => {
                format!("{what}: {why} and nobody was here for this connection.")
            }
        };
        self.note(NoteLevel::Warn, text.clone());
        Some(text)
    }

    pub fn failed(&self, e: &SshError) {
        // A held "remember" secret of a hop that never finished signing in is wiped, never stored.
        {
            let mut st = self.state();
            st.remembering = None;
            st.probe = None;
            st.settled.clear();
        }
        let closed = self.closed_while_waiting(e);
        self.state().in_flight = None;
        let mut failure = Failure::from_error(e);
        if let (Some(text), Failure::Other { message, .. }) = (closed, &mut failure) {
            *message = format!("{text} ({message})");
        }
        if let Failure::HostKey {
            stop: HardStop::Changed { files, .. },
            ..
        } = &mut failure
        {
            *files = self.known_hosts.clone();
        }
        self.send(Request::Failed(failure));
    }

    pub(crate) async fn ask(
        &self,
        ask: Ask,
        note: Option<String>,
        remember: RememberOffer,
    ) -> Reply {
        self.ask_with(ask, note, remember, None, None).await
    }

    async fn ask_with(
        &self,
        ask: Ask,
        note: Option<String>,
        remember: RememberOffer,
        code: Option<CodeOffer>,
        login: Option<LoginOffer>,
    ) -> Reply {
        // Sudo's question says nothing about the sign-in: that is over.
        let credential = match &ask {
            Ask::Ssh(p) => p.kind.tag() != PromptKindTag::HostKey,
            Ask::Sudo { .. } | Ask::StartXServer { .. } => false,
            // Only a state that wants something of the person.
            Ask::Manager(m) => m.at.wants_a_person(),
            _ => true,
        };
        // The hop the answer goes to. A key file's passphrase stays on this machine: it says nothing about the host
        // (HOST_KEY_REPLACE_R3 N1).
        let hop = match &ask {
            Ask::Ssh(p)
                if matches!(
                    p.kind.tag(),
                    PromptKindTag::Password | PromptKindTag::KeyboardInteractive
                ) =>
            {
                Some(p.hop.index)
            }
            Ask::ConfirmRelease { hop, .. } => Some(hop.index),
            _ => None,
        };
        {
            let mut st = self.state();
            if self.unattended {
                st.refusal.get_or_insert(if credential {
                    Refusal::SignIn
                } else {
                    Refusal::HostKey
                });
                return Reply::Answer(Answer::Cancel);
            }
            st.asked_for_credentials |= credential;
        }
        let (reply, rx) = oneshot::channel();
        if self
            .tx
            .send(Request::Card(Card {
                ask,
                note,
                remember,
                code,
                login,
                reply,
            }))
            .await
            .is_err()
        {
            return Reply::Answer(Answer::Cancel);
        }
        let reply = rx.await.unwrap_or(Reply::Answer(Answer::Cancel));
        if let Some(hop) = hop
            && matches!(
                &reply,
                Reply::Answer(Answer::Secret(_) | Answer::Responses(_))
                    | Reply::AnswerAndRemember(Answer::Secret(_) | Answer::Responses(_))
                    | Reply::Confirm(true)
                    | Reply::FillCode(_)
                    | Reply::SendSaved
                    | Reply::UseOffered { .. }
            )
        {
            self.state().answered.insert(hop);
        }
        reply
    }

    /// The credential planned for this hop: the target's for the target, a jump host's own for a jump hop.
    fn planned(&self, hop: &HopLabel) -> Option<Planned<'_>> {
        if hop.is_target() {
            let taken = || self.offered().filter(|_| self.state().took_offered);
            if let Some(o) = taken() {
                return Some(Planned {
                    plan: &o.plan,
                    scope: self.scope.clone(),
                    prod: self.plan.prod || o.prod,
                });
            }
            self.plan.target.as_ref().map(|plan| Planned {
                plan,
                scope: self.scope.clone(),
                prod: self.plan.prod,
            })
        } else {
            self.plan
                .jumps
                .iter()
                .find(|j| j.matches(hop))
                .map(|j| Planned {
                    plan: &j.plan,
                    scope: Scope {
                        host: j.host.clone(),
                        port: j.port,
                        user: j.user.clone(),
                    },
                    prod: self.plan.prod || j.prod,
                })
        }
    }

    /// Another session's login for a target without one.
    fn offered(&self) -> Option<&OfferedLogin> {
        (self.plan.offered.as_ref()).filter(|_| self.plan.target.is_none())
    }

    /// The login the card of `p` names on a button: only where a press could send it, by the same rules as a stored
    /// password that goes by itself, and only for exactly the login's own user.
    fn offered_for(&self, p: &Prompt, kbd_first: bool) -> Option<&OfferedLogin> {
        let o = self.offered()?;
        let s = &self.scope;
        let asks_password = match p.kind.tag() {
            PromptKindTag::Password => p.may_release_stored_secret(),
            PromptKindTag::KeyboardInteractive => {
                kbd_first
                    && p.may_answer_with_stored_secret()
                    && p.is_single_secret_question()
                    && !looks_like_second_factor(p)
                    && (!self.has_code(&p.hop) || names_password(p))
                    && kbd_declined(&o.plan.id).is_none()
            }
            _ => false,
        };
        (asks_password
            && p.attempt == 1
            && key_known_before(p)
            && p.hop.is_target()
            && (&p.hop.host, p.hop.port, &p.hop.user) == (&s.host, s.port, &s.user)
            && o.plan.username.as_ref() == Some(&p.hop.user)
            && o.plan.external.is_none()
            && !self.state().took_offered)
            .then_some(o)
    }

    /// A one-time code is set up for this hop, whether or not the card may offer it now.
    fn has_code(&self, hop: &HopLabel) -> bool {
        (self.plan.codes.iter()).any(|c| c.is_for(&hop.user, &hop.host, hop.port))
    }

    /// The one-time code set up for this question's hop, when the card may offer it: a keyboard-interactive round with
    /// exactly one question, whatever its place and text (M3), and at most two codes per hop and connection, the
    /// second only after the server refused the first (M4).
    fn code_for(&self, p: &Prompt) -> Option<&OtpRow> {
        let PromptKind::KeyboardInteractive { prompts, .. } = &p.kind else {
            return None;
        };
        if prompts.len() != 1 {
            return None;
        }
        let row = self
            .plan
            .codes
            .iter()
            .find(|c| c.is_for(&p.hop.user, &p.hop.host, p.hop.port))?;
        match self.state().codes.get(&p.hop.index) {
            None => Some(row),
            Some((1, attempt)) if p.attempt > *attempt => Some(row),
            Some(_) => None,
        }
    }

    /// Takes one code for the question `p` from the vault. The destination is what the engine verified for this very
    /// question, never what a window shows (M1).
    async fn take_code(&self, p: &Prompt, id: &str, pressed: Pressed) -> Result<Secret, NoCode> {
        let Some(vault) = self.vault.clone() else {
            return Err(NoCode::Store(myxterm_vault::Error::Unsupported));
        };
        let (id, hop, key) = (id.to_string(), p.hop.clone(), p.host_key.fingerprint());
        let key_known = key_known_before(p);
        let work = move || {
            let to = OtpDestination {
                user: &hop.user,
                host: &hop.host,
                port: hop.port,
                key: &key,
                key_known,
            };
            vault.release_code(&id, &to, unix_now(), pressed)
        };
        let code = match tokio::runtime::Handle::try_current() {
            Ok(rt) => rt.spawn_blocking(work).await.unwrap_or_else(|_| {
                Err(NoCode::Store(myxterm_vault::Error::Backend(
                    "reading it failed unexpectedly".into(),
                )))
            }),
            Err(_) => work(),
        }?;
        let text = std::str::from_utf8(code.expose()).map_err(|_| {
            NoCode::Store(myxterm_vault::Error::Backend("the code isn't text".into()))
        })?;
        let mut st = self.state();
        let sent = st.codes.entry(p.hop.index).or_insert((0, 0));
        *sent = (sent.0 + 1, p.attempt);
        Ok(Secret::new(text))
    }

    /// The stored password for `p`, or why not (a note for the manual card; `None` = nothing worth saying).
    async fn try_release(&self, p: &Prompt, kbd_first: bool) -> Result<Secret, Unsent> {
        let kbd = p.kind.tag() == PromptKindTag::KeyboardInteractive;
        let Some(planned) = self.planned(&p.hop) else {
            if !p.hop.is_target() && self.plan.target.is_some() && !kbd && p.attempt == 1 {
                return Err(say(format!(
                    "The target's stored credential is never sent to a jump host. Type the password for {}@{}.",
                    p.hop.user, p.hop.host
                )));
            }
            return Err(Unsent::Type(None));
        };
        let (plan, s, prod) = (planned.plan, planned.scope, planned.prod);
        let label = &plan.label;
        let manager = plan.external.filter(|_| self.asks_managers());
        if manager.is_some() && self.state().typed_instead.contains(&p.hop.index) {
            return Err(Unsent::Type(None));
        }
        // Another try of a manager's password takes a person's press, on the card that says it was refused. Every other rule of
        // the first try holds for it: another factor's question isn't one for this password.
        let refused_here =
            manager.is_some() && self.state().stored_rejected.contains_key(&p.hop.index);
        let first;
        let p = match refused_here {
            true => {
                first = Prompt {
                    attempt: 1,
                    ..p.clone()
                };
                &first
            }
            false => p,
        };
        if p.attempt != 1
            || (kbd
                && (!kbd_first || !p.is_single_secret_question() || looks_like_second_factor(p)))
        {
            return Err(Unsent::Type(None));
        }
        if kbd
            && manager.is_none()
            && let Some(why) = kbd_declined(&plan.id)
        {
            if why == Decline::Refused {
                // The card offers "Update the saved password" for this credential (remember_offer).
                let mut st = self.state();
                st.refused.insert(p.hop.index);
                st.replaceable.insert(p.hop.index);
            }
            return Err(say(match why {
                Decline::Refused => format!(
                    "\"{label}\" isn't used for keyboard-interactive questions again in this app run: the server refused it earlier. Type the password."
                ),
                Decline::Ambiguous => format!(
                    "\"{label}\" isn't used for keyboard-interactive questions again in this app run: an earlier sign-in failed after further questions, and the server didn't say which answer was wrong. Type the answers."
                ),
            }));
        }
        if let Some(provider) = plan.external.filter(|_| manager.is_none()) {
            return Err(say(format!(
                "\"{label}\" comes from {}; using it at sign-in is not enabled yet for this kind of connection. Type the password.",
                provider.name()
            )));
        }
        if !key_known_before(p) {
            let held = self.state().certificate_held.get(&p.hop.index).cloned();
            return Err(say(match held {
                Some(why) => format!(
                    "\"{label}\" wasn't sent automatically: this host has a good certificate, but {why}. Type the password."
                ),
                None => format!(
                    "\"{label}\" wasn't sent automatically because this host's key was trusted just now. Type the password this time."
                ),
            }));
        }
        let engine_ok = if kbd {
            p.may_answer_with_stored_secret()
        } else if p.hop.is_target() {
            p.may_release_stored_secret()
        } else {
            p.may_release_own_secret()
        };
        if !engine_ok {
            return Err(Unsent::Type(None));
        }
        if p.hop.host != s.host || p.hop.port != s.port || p.hop.user != s.user {
            return Err(say(format!(
                "\"{label}\" belongs to {}@{}; this prompt is for {}@{}.",
                s.user, s.host, p.hop.user, p.hop.host
            )));
        }
        if let Some(u) = &plan.username
            && *u != p.hop.user
        {
            return Err(say(other_user_text(label, u, &p.hop.user)));
        }
        let Some(vault) = self.vault.clone() else {
            return Err(say(format!(
                "The credential store isn't available, so \"{label}\" can't be used."
            )));
        };
        if let Some(kind) = manager {
            let way = Way {
                hop: p.hop.clone(),
                kind,
                plan,
                prod,
                tag: p.kind.tag(),
            };
            if !refused_here && !self.state().released.insert(p.hop.index) {
                return Err(say(format!(
                    "\"{label}\" was already used on this connection."
                )));
            }
            let r = self.ask_manager(&way, refused_here).await;
            if matches!(r, Err(Unsent::Type(_))) {
                self.state().typed_instead.insert(p.hop.index);
            }
            return r;
        }
        {
            let mut st = self.state();
            if !st.released.insert(p.hop.index) {
                return Err(say(format!(
                    "\"{label}\" was already used on this connection."
                )));
            }
        }
        let pressed = p.hop.is_target() && self.state().took_offered;
        // The press named the login and this computer: that is the question, except on PROD, where it is asked again.
        let asks = match self.offered().filter(|_| pressed) {
            Some(o) => o.prod || self.plan.prod,
            None => plan.require_presence,
        };
        if asks {
            let ask = Ask::ConfirmRelease {
                hop: p.hop.clone(),
                credential: label.clone(),
                unproven: plan.unproven,
                becomes_own: pressed && self.state().took_always,
            };
            match self.ask(ask, None, RememberOffer::None).await {
                Reply::Confirm(true) => {}
                _ => return Err(Unsent::Type(None)),
            }
        }
        let asked = asks || pressed;
        let id = plan.id.clone();
        let host = p.hop.host.clone();
        // A jump hop gets only a credential that names it exactly, and so does a target that another session's is for.
        let exact_scope = !p.hop.is_target() || pressed;
        let user = p.hop.user.clone();
        let still = plan.still.clone();
        let release = move || {
            let released = vault.release_to(
                &id,
                &Destination {
                    user: Some(&user),
                    host: &host,
                    encrypted: true,
                    prod,
                    exact_scope,
                    // Only reached after a Yes on the card when the plan asks.
                    confirmed: asked,
                    in_band: false,
                },
            );
            // The last look, after everything that can take time (the card, the store's own question).
            still.holds().then_some(released)
        };
        let res = match tokio::runtime::Handle::try_current() {
            Ok(rt) => match rt.spawn_blocking(release).await {
                Ok(r) => r,
                Err(_) => {
                    return Err(say(format!(
                        "Reading \"{label}\" failed unexpectedly. Type the password."
                    )));
                }
            },
            Err(_) => release(),
        };
        let refused = |st: &mut State| {
            st.replaceable.insert(p.hop.index);
        };
        let Some(res) = res else {
            return Err(say(stale_text(label)));
        };
        match res {
            Ok(rel) => match std::str::from_utf8(rel.secret.expose()) {
                Ok(text) => {
                    let secret = Secret::new(text);
                    self.state().in_flight = Some(InFlight {
                        hop: p.hop.index,
                        kind: p.kind.tag(),
                        id: plan.id.clone(),
                        label: label.clone(),
                        asked,
                        answered_after: 0,
                        kept: kbd.then(|| Secret::new(text)),
                        manager: None,
                        again: false,
                    });
                    Ok(secret)
                }
                Err(_) => Err(say(format!(
                    "\"{label}\" isn't valid text, so it can't be sent as a password. Type the password."
                ))),
            },
            Err(e) => {
                {
                    let mut st = self.state();
                    if !matches!(e, myxterm_vault::Error::OtherUser { .. }) {
                        refused(&mut st);
                    }
                    if matches!(e, myxterm_vault::Error::Rejected(_)) {
                        st.refused.insert(p.hop.index);
                    }
                }
                Err(say(refusal_text(label, &p.hop.user, &e)))
            }
        }
    }

    /// Whether `p`'s card offers "Remember this password".
    fn remember_offer(&self, p: &Prompt, kbd_first: bool) -> RememberOffer {
        match &p.kind {
            PromptKind::Password => {}
            PromptKind::KeyboardInteractive { .. }
                if kbd_first
                    && p.is_single_secret_question()
                    && !p.after_partial_success
                    && !looks_like_second_factor(p)
                    && !(self.has_code(&p.hop) && names_one_time_code(p)) => {}
            _ => return RememberOffer::None,
        }
        let Some(vault) = &self.vault else {
            // No credential store wired to this connection (tests, Files-only brokers): nothing to offer.
            return RememberOffer::None;
        };
        // The server refused the hop's own stored password (changed on the server): update that credential in
        // place, never a second one. Only for a keychain-stored login (a password-manager source is changed there).
        if let Some(planned) = self.planned(&p.hop)
            && planned.plan.external.is_some()
        {
            // It lives in the manager and is changed there: no second copy here.
            return RememberOffer::None;
        }
        if let Some(planned) = self.planned(&p.hop)
            && self.state().refused.contains(&p.hop.index)
        {
            // Unticked on a keyboard-interactive card: its question is server-chosen (a one-time code in another
            // language would pass the filters above), so replacing the saved password takes the user's tick.
            return RememberOffer::Update {
                credential: planned.plan.id.clone(),
                label: planned.plan.label.clone(),
                store: vault.store_name(),
                ticked: p.kind == PromptKind::Password
                    && !self.state().took_offered
                    && myxterm_vault::remember::update_ticked(planned.prod),
            };
        }
        if !self.plan.remember.iter().any(|s| s.matches(&p.hop)) {
            return RememberOffer::Unavailable(if p.hop.is_target() {
                self.plan.not_remembered()
            } else {
                format!(
                    "To remember the password of jump host {}@{}, save a session for it.",
                    p.hop.user, p.hop.host
                )
            });
        }
        // A hop that has a usable credential of its own keeps it; one that couldn't be used may get a new one.
        if self.planned(&p.hop).is_some() && !self.state().replaceable.contains(&p.hop.index) {
            return RememberOffer::None;
        }
        if p.hop.host.contains('*') {
            return RememberOffer::None;
        }
        RememberOffer::Offered {
            label: myxterm_vault::default_label(
                Some(&p.hop.user),
                &p.hop.host,
                (p.hop.port != 22).then_some(p.hop.port),
            ),
            store: vault.store_name(),
        }
    }

    /// Holds the typed answer of a "Remember" / "Update" card until its hop finishes signing in.
    fn hold(&self, p: &Prompt, secret: &Secret, offer: &RememberOffer) {
        if self
            .state()
            .remembering
            .as_ref()
            .is_some_and(|r| r.hop == p.hop.index && r.accepted)
        {
            // An accepted password of this hop is kept; a later answer never replaces it.
            return;
        }
        let typed = || myxterm_vault::Secret::from_slice(secret.expose().as_bytes());
        let keep = match offer {
            RememberOffer::Offered { label, .. } => {
                let Some(slot) = self.plan.remember.iter().find(|s| s.matches(&p.hop)) else {
                    return;
                };
                Keep::New {
                    session: slot.session.clone(),
                    made_for: slot.made_for.clone(),
                    held: Held::new(typed(), Some(&p.hop.user), &p.hop.host, label, false),
                }
            }
            // Only the credential planned for this very hop is ever updated.
            RememberOffer::Update {
                credential, label, ..
            } => {
                let Some(plan) = self
                    .planned(&p.hop)
                    .map(|pl| pl.plan)
                    .filter(|plan| plan.id == *credential)
                else {
                    return;
                };
                let held = HeldUpdate::new(credential, label, Some(&p.hop.user), typed());
                Keep::Update(held, plan.still.clone())
            }
            _ => return,
        };
        self.state().remembering = Some(Remembering {
            hop: p.hop.index,
            kind: p.kind.tag(),
            accepted: false,
            keep,
        });
    }

    /// The offered login goes out with "Remember" ticked: it becomes the session's own once the server accepted it.
    fn hold_offered(&self, p: &Prompt) {
        let Some(o) = self.offered() else { return };
        let Some(slot) = self.plan.remember.iter().find(|s| s.matches(&p.hop)) else {
            return;
        };
        self.state().remembering = Some(Remembering {
            hop: p.hop.index,
            kind: p.kind.tag(),
            accepted: false,
            keep: Keep::Assign {
                session: slot.session.clone(),
                made_for: slot.made_for.clone(),
                credential: o.plan.id.clone(),
                label: o.plan.label.clone(),
                still: o.plan.still.clone(),
            },
        });
    }

    /// The hop finished signing in: store a held secret the server accepted (on the blocking pool).
    fn store_remembered(&self, hop: &HopLabel) {
        let r = {
            let mut st = self.state();
            match st.remembering.take() {
                Some(r) if r.hop == hop.index && r.accepted => r,
                Some(r) if r.hop != hop.index => {
                    st.remembering = Some(r);
                    return;
                }
                _ => return,
            }
        };
        let Some(vault) = self.vault.clone() else {
            return;
        };
        let tx = self.tx.clone();
        let hop = hop.clone();
        let work = move || {
            let store = vault.store_name();
            let slow_tx = tx.clone();
            let on_slow = || {
                let _ = slow_tx.blocking_send(Request::Note(Note {
                    level: NoteLevel::Warn,
                    text: store_slow_text(&store),
                    action: None,
                }));
            };
            let (session, made_for, held) = match r.keep {
                Keep::New {
                    session,
                    made_for,
                    held,
                } => (session, made_for, held),
                Keep::Assign {
                    session,
                    made_for,
                    credential,
                    label,
                    still,
                } => {
                    // The app writes the sessions file, and only if that session still leads there.
                    if still.holds() {
                        let _ = tx.blocking_send(Request::Remembered {
                            hop,
                            session,
                            made_for,
                            credential,
                            label,
                        });
                    }
                    return;
                }
                Keep::Update(held, still) if !still.holds() => {
                    let _ = tx.blocking_send(Request::Note(Note {
                        level: NoteLevel::Warn,
                        text: stale_update_text(held.label()),
                        action: None,
                    }));
                    return;
                }
                Keep::Update(held, _) => {
                    // Same credential, new secret: nothing to assign, every session using it already points at it.
                    let saved = update_blocking(&vault, held, STORE_SLOW, on_slow);
                    if let Ok((id, _)) = &saved {
                        // The new secret may answer keyboard-interactive questions again (the app's own update
                        // path clears this too; a broker-level vault doesn't).
                        clear_kbd_declined(id);
                    }
                    let (text, error) = myxterm_vault::remember::update_notice(&saved, &store);
                    let _ = tx.blocking_send(Request::Note(Note {
                        level: if error {
                            NoteLevel::Warn
                        } else {
                            NoteLevel::Info
                        },
                        text,
                        action: None,
                    }));
                    return;
                }
            };
            let saved = remember_blocking(&vault, held, STORE_SLOW, on_slow);
            let (text, error) = myxterm_vault::remember::notice(&saved, &store);
            // Blocking sends (this runs on the blocking pool): the pane's task drains the queue whether or not the
            // tab is drawn, and a lost "Remembered" would leave the credential unassigned.
            let _ = tx.blocking_send(Request::Note(Note {
                level: if error {
                    NoteLevel::Warn
                } else {
                    NoteLevel::Info
                },
                text,
                action: None,
            }));
            if let Ok((credential, label)) = saved {
                let _ = tx.blocking_send(Request::Remembered {
                    hop,
                    session,
                    made_for,
                    credential,
                    label,
                });
            }
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => drop(rt.spawn_blocking(work)),
            Err(_) => work(),
        }
    }

    /// Proxy sign-in with a stored credential (SSH-010, SSH_PROXIES_R1 B6), under the same gates as the SSH
    /// release: keychain-stored only (no password manager yet), the credential must be scoped and its scope must
    /// allow the proxy host (checked by the vault at release), its login must equal the proxy user, at most one
    /// release per connection, a presence card when the credential asks for one, and a refused password is marked
    /// rejected and never re-sent. Refusals here stop the connection before anything is sent.
    pub fn proxy_auth(
        self: &Arc<Self>,
        cred: ProxyCredential,
        proxy_user: Option<&str>,
        proxy: &myxterm_ssh::ProxyServer,
    ) -> Result<myxterm_ssh::ProxyAuth, String> {
        let plan = cred.plan;
        let label = plan.label.clone();
        if let Some(provider) = plan.external {
            return Err(format!(
                "\"{label}\" comes from {}; proxy sign-in with it is not enabled yet",
                provider.name()
            ));
        }
        if !cred.password {
            return Err(format!(
                "\"{label}\" is a key passphrase, not a password, so it is never sent to a proxy"
            ));
        }
        if !cred.scoped {
            return Err(format!(
                "\"{label}\" may be sent to any host, so it isn't used for a proxy: add the proxy host {} to its hosts in Credentials",
                proxy.host
            ));
        }
        let user = match (proxy_user, plan.username.as_deref()) {
            (Some(p), Some(c)) if p != c => {
                return Err(format!(
                    "\"{label}\" is for user {c}; the proxy user is {p}"
                ));
            }
            (Some(p), _) => p.to_string(),
            (None, Some(c)) => c.to_string(),
            (None, None) => {
                return Err(format!("\"{label}\" has no login name: set the proxy user"));
            }
        };
        let Some(vault) = self.vault.clone() else {
            return Err(format!(
                "The credential store isn't available, so \"{label}\" can't be used for the proxy."
            ));
        };
        let what = format!("{} {}:{}", proxy.kind.name(), proxy.host, proxy.port);
        let used = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let me = self.clone();
        let (id, host, presence) = (plan.id.clone(), proxy.host.clone(), plan.require_presence);
        let still = plan.still.clone();
        let prod = self.plan.prod;
        let (l2, u2, w2, v2) = (label.clone(), user.clone(), what.clone(), vault.clone());
        let fetch = move || -> myxterm_ssh::proxy::PasswordFuture {
            let (me, used, id, host) = (me.clone(), used.clone(), id.clone(), host.clone());
            let (label, user, what, vault) = (l2.clone(), u2.clone(), w2.clone(), v2.clone());
            let still = still.clone();
            Box::pin(async move {
                if used.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return Err(format!("\"{label}\" was already used on this connection"));
                }
                if presence {
                    let ask = Ask::ConfirmProxyRelease {
                        proxy: what,
                        user,
                        credential: label.clone(),
                    };
                    match me.ask(ask, None, RememberOffer::None).await {
                        Reply::Confirm(true) => {}
                        _ => return Err("proxy sign-in was not confirmed".into()),
                    }
                }
                // Proxy sign-in (SOCKS5 user/password, HTTP Basic) is not encrypted: only a credential marked "may be
                // sent unencrypted" that lists the proxy host exactly, and never for a PROD session (VAULT_R1 §5,
                // REMEMBER_PW_R2 B4).
                let release = move || {
                    vault.release_to(
                        &id,
                        &Destination {
                            user: None,
                            host: &host,
                            encrypted: false,
                            prod,
                            exact_scope: true,
                            confirmed: presence,
                            in_band: false,
                        },
                    )
                };
                let res = match tokio::runtime::Handle::try_current() {
                    Ok(rt) => rt
                        .spawn_blocking(release)
                        .await
                        .map_err(|_| format!("reading \"{label}\" failed unexpectedly"))?,
                    Err(_) => release(),
                };
                if !still.holds() {
                    return Err(stale_text(&label));
                }
                match res {
                    Ok(rel) => std::str::from_utf8(rel.secret.expose())
                        .map(|t| zeroize::Zeroizing::new(t.to_string()))
                        .map_err(|_| format!("\"{label}\" isn't valid text")),
                    Err(myxterm_vault::Error::Rejected(_)) => Err(rejected_text(&label)),
                    Err(myxterm_vault::Error::HostNotAllowed { host, .. }) => Err(format!(
                        "\"{label}\" isn't allowed for the proxy host {host} (its host list doesn't include it)"
                    )),
                    Err(myxterm_vault::Error::Unencrypted { prod: true, .. })
                    | Err(myxterm_vault::Error::AnyHostToProd(_)) => Err(format!(
                        "\"{label}\" isn't sent to the proxy of a PROD session: proxy sign-in is not encrypted"
                    )),
                    Err(myxterm_vault::Error::Unencrypted { .. }) => Err(format!(
                        "\"{label}\" can't be used for the proxy: proxy sign-in is not encrypted, so the credential must be marked \"May be sent unencrypted\" and list the proxy host exactly (Credentials)"
                    )),
                    Err(myxterm_vault::Error::ScopeNotExact { .. }) => Err(format!(
                        "\"{label}\" matches the proxy host only through a wildcard; list the proxy host exactly in Credentials"
                    )),
                    Err(e) => Err(format!("\"{label}\" couldn't be used: {e}")),
                }
            })
        };
        let me = self.clone();
        let (id, still) = (plan.id.clone(), plan.still.clone());
        Ok(myxterm_ssh::ProxyAuth::new(user, fetch).with_on_rejected(move || {
            if still.holds() {
                vault.mark_rejected(&id);
            }
            me.note(
                NoteLevel::Warn,
                format!("The proxy rejected the stored password for \"{label}\"; it won't be sent again until it is updated in Credentials."),
            );
        }))
    }

    fn certificate(&self, hop: &HopLabel, text: String) {
        let mut st = self.state();
        let said = st.certificates.entry(hop.index).or_default();
        if said.len() < MAX_CERTIFICATE_LINES {
            said.push(text);
        }
    }

    fn take_certificates(&self, hop: usize) -> Option<String> {
        self.state().certificates.remove(&hop).map(|c| c.join(" "))
    }

    fn save_host_keys(&self, hop: &HopLabel) {
        let keys: Vec<PendingSave> = {
            let mut st = self.state();
            let (mine, rest) = std::mem::take(&mut st.pending_save)
                .into_iter()
                .partition(|s| s.hop.index == hop.index);
            st.pending_save = rest;
            mine
        };
        let Some(path) = self.save_file.clone() else {
            if !keys.is_empty() {
                self.note(
                    NoteLevel::Warn,
                    "No known_hosts file to save the host key to; it was trusted for this connection only.",
                );
            }
            return;
        };
        for save in keys {
            let tx = self.tx.clone();
            let path = path.clone();
            let work = move || {
                let r = save_key(&path, &save);
                let hop = &save.hop;
                let text = match r {
                    Ok(()) => Note {
                        level: NoteLevel::Info,
                        text: format!("Saved the host key of {} to {}.", hop.host, path.display()),
                        action: None,
                    },
                    Err(e) => Note {
                        level: NoteLevel::Warn,
                        text: format!(
                            "Couldn't save the host key of {} to {}: {e}. It was trusted for this connection only.",
                            hop.host,
                            path.display()
                        ),
                        action: None,
                    },
                };
                let _ = tx.try_send(Request::Note(text));
            };
            match tokio::runtime::Handle::try_current() {
                Ok(rt) => drop(rt.spawn_blocking(work)),
                Err(_) => work(),
            }
        }
    }
}

fn save_key(path: &std::path::Path, save: &PendingSave) -> std::io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.exists()
    {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            b.mode(0o700);
        }
        b.create(dir)?;
    }
    let add = match save.under_authority {
        true => KnownHosts::add_under_authority,
        false => KnownHosts::add,
    };
    add(path, &save.hop.host, save.hop.port, &save.key, false).map(|_| ())
}

/// Credentials that failed at a keyboard-interactive question in this app run, and why: not used for
/// keyboard-interactive again until rotated ([`clear_kbd_declined`]). Process-wide, so a reconnect or another tab
/// doesn't repeat it.
pub(crate) fn is_kbd_declined(id: &str) -> bool {
    kbd_declined(id).is_some()
}

fn kbd_declined_set() -> std::sync::MutexGuard<'static, HashMap<String, Decline>> {
    static S: std::sync::OnceLock<Mutex<HashMap<String, Decline>>> = std::sync::OnceLock::new();
    S.get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn kbd_declined(id: &str) -> Option<Decline> {
    kbd_declined_set().get(id).copied()
}

/// The user rotated the secret of `id` (or signed in with an equal typed password): it may answer
/// keyboard-interactive questions again.
pub fn clear_kbd_declined(id: &str) {
    kbd_declined_set().remove(id);
}

/// The note after connecting with legacy algorithms allowed (#346, Fable Q4): which were used, or that none were
/// needed and the option can go. `None` when the session doesn't allow them.
fn legacy_note(allowed: bool, used: Option<&[String]>) -> Option<String> {
    let used = used.unwrap_or_default();
    if !used.is_empty() {
        return Some(format!(
            "Legacy algorithms in use on this connection: {}. They are weaker; use them only for equipment that offers nothing newer.",
            used.join(", ")
        ));
    }
    allowed.then(|| {
        "Legacy algorithms are allowed for this session but this connection didn't need them: you can turn them off in Edit session > Advanced SSH.".to_string()
    })
}

/// Equal secrets, compared without an early exit on the first differing byte.
fn same_secret(a: &Secret, b: &Secret) -> bool {
    let (a, b) = (a.expose().as_bytes(), b.expose().as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The note after a keyboard-interactive release failed. Refused at once: plain words, the card offers the update.
/// After further answers: the server doesn't say which answer was wrong, so the password is not blamed (Fable M4).
fn kbd_failed_text(label: &str, answered_after: u32) -> String {
    if answered_after == 0 {
        format!(
            "The server refused the stored password of \"{label}\" at its first question. It won't be sent automatically again in this app run."
        )
    } else {
        let more = if answered_after == 1 {
            "1 more question".to_string()
        } else {
            format!("{answered_after} more questions")
        };
        format!(
            "Signing in failed after the stored password of \"{label}\" answered the first question and you answered {more}. The server doesn't say which answer was wrong; if a one-time code was mistyped, the saved password is still right. It won't answer such questions again in this app run, unless you sign in now by typing the same password."
        )
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The host's key was trusted before this connection (recorded, or certified by a recorded authority): neither accepted
/// nor replaced during it, nor pinned.
fn key_known_before(p: &Prompt) -> bool {
    p.host_key_status.is_some_and(HostKeyStatus::known_host) && !p.host_key_first_use
}

/// Why no stored code was sent, in plain words.
fn no_code_text(why: &NoCode) -> String {
    match why {
        NoCode::OtherDestination => {
            "The stored one-time code belongs to another sign-in. Type the code.".into()
        }
        NoCode::OtherKey => {
            "The host key changed since this code was set up, so it wasn't sent. Type the code; to use the stored one again, set it up anew in Edit session.".into()
        }
        NoCode::KeyJustTrusted => {
            "The one-time code wasn't sent: this host's key was accepted just now. Type the code.".into()
        }
        NoCode::Wait(_) => "The next code isn't there yet.".into(),
        NoCode::Store(e) => format!("The stored one-time code couldn't be used: {e}. Type the code."),
    }
}

/// Whether a question names a password, in the languages of common PAM translations. Only for hops with a one-time
/// code, where a question that doesn't is left to the person: it can withhold a password, never cause one to be sent
/// that wouldn't be sent without a code.
fn names_password(p: &Prompt) -> bool {
    const WORDS: &[&str] = &[
        "password",
        "passwort",
        "kennwort",
        "mot de passe",
        "contrase",
        "senha",
        "пароль",
        "密码",
    ];
    let PromptKind::KeyboardInteractive { prompts, .. } = &p.kind else {
        return false;
    };
    !names_one_time_code(p)
        && prompts.iter().any(|q| {
            let text = q.text.as_str().to_lowercase();
            WORDS.iter().any(|w| text.contains(w))
        })
}

/// Whether a round names a one-time password in another language than English ("Einmalpasswort", "Одноразовый
/// пароль"): [`looks_like_second_factor`] knows the English words only, and most of these contain the word for a
/// password (OTP_STORE_R2 N1). Asked only on hops with a one-time code; it can only withhold.
fn names_one_time_code(p: &Prompt) -> bool {
    const WORDS: &[&str] = &[
        "einmal",
        "usage unique",
        "un solo uso",
        "un uso",
        "uso único",
        "uso unico",
        "código",
        "monouso",
        "jednoraz",
        "одноразов",
        "код",
        "一次性",
        "动态",
        "動態",
        "验证",
        "驗證",
    ];
    let PromptKind::KeyboardInteractive {
        name,
        instructions,
        prompts,
    } = &p.kind
    else {
        return false;
    };
    let mut text = format!("{} {}", name.as_str(), instructions.as_str());
    for q in prompts {
        text.push(' ');
        text.push_str(q.text.as_str());
    }
    let text = text.to_lowercase();
    WORDS.iter().any(|w| text.contains(w))
}

/// Server text that names a second factor. Matching server text can only *withhold* a stored password (never send
/// one): a question that mentions a code, token or similar is never answered automatically or remembered.
fn looks_like_second_factor(p: &Prompt) -> bool {
    const WORDS: &[&str] = &[
        "code",
        "otp",
        "token",
        "one-time",
        "one time",
        "verification",
        "verify",
        "passcode",
        "2fa",
        "mfa",
        "authenticator",
        "duo",
        "pin",
        "challenge",
        "response",
    ];
    let PromptKind::KeyboardInteractive {
        name,
        instructions,
        prompts,
    } = &p.kind
    else {
        return false;
    };
    let mut text = format!("{} {}", name.as_str(), instructions.as_str());
    for q in prompts {
        text.push(' ');
        text.push_str(q.text.as_str());
    }
    let text = text.to_ascii_lowercase();
    WORDS.iter().any(|w| text.contains(w))
}

/// "Key file id_lab wasn't found; the server asks for a password instead." for configured key files that couldn't be
/// used (BUG-056). Names only, never paths; control characters are dropped.
pub(crate) fn key_files_text(files: &[(String, KeyFileProblem)], kind: PromptKindTag) -> String {
    let clean = |n: &str| n.chars().filter(|c| !c.is_control()).collect::<String>();
    let mut out = String::new();
    for (name, problem) in files {
        let what = match problem {
            KeyFileProblem::NotFound => "wasn't found",
            KeyFileProblem::Unreadable => "couldn't be read",
        };
        if !out.is_empty() {
            out.push_str("; ");
        }
        let lead = if out.is_empty() {
            "Key file"
        } else {
            "key file"
        };
        out.push_str(&format!("{lead} {} {what}", clean(name)));
    }
    out.push_str(match kind {
        PromptKindTag::Password => "; the server asks for a password instead.",
        _ => "; signing in continues with the server's questions.",
    });
    out
}

pub(crate) fn rejected_text(label: &str) -> String {
    format!(
        "Stored password for \"{label}\" was rejected; enter it manually or update it in Credentials."
    )
}

/// Why the vault didn't give a login out, for the ordinary card.
pub(crate) fn refusal_text(label: &str, user: &str, e: &myxterm_vault::Error) -> String {
    use myxterm_vault::Error as E;
    match e {
        E::OtherUser { of, .. } => other_user_text(label, of, user),
        E::Rejected(_) => rejected_text(label),
        E::HostNotAllowed { host, .. } => format!(
            "\"{label}\" isn't allowed for {host} (its host list doesn't include it). Type the password or edit the credential."
        ),
        E::AnyHostToProd(_) => format!(
            "\"{label}\" allows any host, so it isn't sent to a PROD session. Type the password, or give the credential an explicit host list."
        ),
        E::ScopeNotExact { host, .. } => format!(
            "\"{label}\" matches {host} only through a wildcard; a jump host gets only a credential that lists it exactly. Type the password or edit the credential."
        ),
        e => format!("\"{label}\" couldn't be used: {e}."),
    }
}

/// `work` on the blocking pool, or here when there is no runtime. `None`: it panicked.
pub(crate) async fn now_or_blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => rt.spawn_blocking(work).await.ok(),
        Err(_) => Some(work()),
    }
}

/// Dropped when a question asked in the open tab has ended, however it did.
pub(crate) struct Gone(pub(crate) mpsc::Sender<Request>);

impl Drop for Gone {
    fn drop(&mut self) {
        let _ = self.0.try_send(Request::CardGone);
    }
}

impl UiBroker {
    /// A person is at the pane and may be asked.
    pub(crate) fn somebody_is_here(&self) -> bool {
        !self.unattended
            && (!self.nobody_at_pane || self.came.load(std::sync::atomic::Ordering::Acquire))
    }

    pub(crate) fn somebody_came(&self) {
        self.came.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn managers(&self) -> Managers {
        self.plan.managers
    }

    pub(crate) fn vault(&self) -> Option<Arc<dyn Vault>> {
        self.vault.clone()
    }

    pub(crate) fn sender(&self) -> mpsc::Sender<Request> {
        self.tx.clone()
    }

    /// Every hop whose own login is in a password manager, nearest first.
    pub(crate) fn manager_ways(&self, target: &HopLabel) -> Vec<Way<'_>> {
        let way = |hop: HopLabel, plan, prod| {
            let plan: &CredentialPlan = plan;
            Some(Way {
                kind: plan.external?,
                hop,
                plan,
                prod,
                tag: PromptKindTag::Password,
            })
        };
        let mut ways: Vec<Way<'_>> = (self.plan.jumps.iter())
            .filter_map(|j| {
                let hop = HopLabel {
                    index: j.hop,
                    count: target.count,
                    host: j.host.clone(),
                    port: j.port,
                    user: j.user.clone(),
                };
                way(hop, &j.plan, self.plan.prod || j.prod)
            })
            .collect();
        ways.sort_by_key(|w| w.hop.index);
        ways.extend(
            (self.plan.target.as_ref()).and_then(|p| way(target.clone(), p, self.plan.prod)),
        );
        ways
    }

    /// What [`UiBroker::before_connecting`] settled for a hop; `None`: its password will be typed.
    pub(crate) fn settled(&self, hop: usize, ready: Option<Ready>) {
        let mut st = self.state();
        match ready {
            Some(r) => {
                st.settled.insert(hop, r);
            }
            None => {
                st.typed_instead.insert(hop);
            }
        }
    }

    pub(crate) fn take_settled(&self, hop: usize) -> Option<Ready> {
        self.state().settled.remove(&hop)
    }

    /// A manager is asked from now on, or isn't any more.
    pub(crate) fn fetching(&self, kind: Option<ProviderKind>) {
        let mut st = self.state();
        match kind {
            Some(k) => st.fetching = Some((k, std::time::Instant::now())),
            None => st.waited = st.fetching.take().map(|(k, since)| (k, since.elapsed())),
        }
    }

    pub(crate) fn sent(&self, f: InFlight) {
        self.state().in_flight = Some(f);
    }

    /// The connection went before the server answered to a password that a manager took its time for: servers close a
    /// sign-in that waits too long.
    fn closed_while_waiting(&self, e: &SshError) -> Option<String> {
        use myxterm_ssh::ErrorKind as K;
        let st = self.state();
        let unanswered = (st.in_flight.as_ref()).is_some_and(|f| f.manager.is_some());
        match (e.kind(), st.waited) {
            (K::Network | K::Protocol | K::Channel, Some((kind, waited)))
                if unanswered && waited >= myxterm_vault::at_sign_in::SLOW =>
            {
                Some(crate::manager::server_closed_text(kind))
            }
            _ => None,
        }
    }

    /// Asks the pane's person whether MyXterm's X server may start. Nobody there: no.
    pub(crate) async fn ask_x_server(&self, hop: HopLabel, full: bool) -> bool {
        if !self.somebody_is_here() {
            return false;
        }
        let _gone = Gone(self.tx.clone());
        let ask = Ask::StartXServer { hop, full };
        matches!(
            self.ask(ask, None, RememberOffer::None).await,
            Reply::Confirm(true)
        )
    }

    /// Asks the pane's person sudo's question. An answer that wasn't typed for it is none.
    pub(crate) async fn ask_sudo(
        &self,
        hop: HopLabel,
        question: myxterm_files::root::SudoQuestion,
    ) -> Option<zeroize::Zeroizing<String>> {
        if !self.somebody_is_here() {
            return None;
        }
        let _gone = Gone(self.tx.clone());
        let ask = Ask::Sudo { hop, question };
        match self.ask(ask, None, RememberOffer::None).await {
            Reply::Answer(Answer::Secret(s)) => {
                Some(zeroize::Zeroizing::new(s.expose().to_string()))
            }
            _ => None,
        }
    }
}

impl Broker for UiBroker {
    async fn prompt(&self, p: Prompt) -> Answer {
        let tag = p.kind.tag();
        if self.nobody_at_pane {
            // Issue #327 (Fable M4): with nobody at the pane nothing is asked and nothing is released. The pane
            // ends its automatic reconnect and says "sign-in needs you"; R asks with the normal cards.
            self.send(Request::NeedsUser(tag));
            return Answer::Cancel;
        }
        // Keyboard-interactive: is this the first question of the attempt? A later one means a second prompt (a
        // one-time code, or the server asking again): a held answer of this attempt is never stored, and a released
        // one's failure is no longer unambiguous.
        let mut wiped = None;
        let kbd_first = if tag == PromptKindTag::KeyboardInteractive {
            let mut st = self.state();
            let n = st.kbd_seen.entry((p.hop.index, p.attempt)).or_insert(0);
            *n += 1;
            let first = *n == 1;
            if !first {
                if st
                    .remembering
                    .as_ref()
                    .is_some_and(|r| r.hop == p.hop.index && r.kind == tag)
                {
                    wiped = st.remembering.take().map(|r| r.keep);
                }
                if let Some(f) = st.in_flight.as_mut()
                    && f.hop == p.hop.index
                    && f.kind == tag
                {
                    f.answered_after += 1;
                }
                // The server asks for a password again in the same attempt: the earlier typed answer may have been
                // wrong, so it proves nothing about the stored one.
                if p.is_single_secret_question()
                    && !looks_like_second_factor(&p)
                    && let Some(pr) = st.probe.as_mut()
                    && pr.hop == p.hop.index
                {
                    pr.matched = false;
                }
            }
            first
        } else {
            false
        };
        if let Some(keep) = wiped {
            // Said once, so a ticked box that stores nothing is not a surprise (#359: password, menu, code).
            self.note(
                NoteLevel::Info,
                match keep {
                    Keep::Update(h, _) => format!(
                        "The new password for \"{}\" won't be saved: the server asked another question in the same sign-in, so it isn't certain which answer was the password. Update it in Credentials.",
                        h.label()
                    ),
                    Keep::Assign { label, .. } => format!(
                        "\"{label}\" isn't set as this session's login: the server asked another question in the same sign-in, so it isn't certain which answer was the password."
                    ),
                    Keep::New { .. } => "The typed password won't be remembered: the server asked another question in the same sign-in, so it isn't certain which answer was the password.".to_string(),
                },
            );
        }
        let mut note = None;
        let secret_question = matches!(
            tag,
            PromptKindTag::Password | PromptKindTag::KeyboardInteractive
        );
        // A configured key file that couldn't be used is said once, with this hop's first password or
        // keyboard-interactive question: on its card, or as a pane note when a stored secret answers it (BUG-056).
        let key_files = if secret_question {
            self.state()
                .key_files_unavailable
                .remove(&p.hop.index)
                .map(|f| key_files_text(&f, tag))
        } else {
            None
        };
        // The same for the user certificates that didn't sign in: why, before a password is typed instead.
        let key_files = match secret_question.then(|| self.take_certificates(p.hop.index)) {
            Some(Some(c)) => Some(match key_files {
                Some(k) => format!("{k} {c}"),
                None => c,
            }),
            _ => key_files,
        };
        let code_row = self.code_for(&p).cloned();
        // With a code set up, a first question that doesn't name the password may be for the code: nothing is sent by
        // itself, the card offers both (OTP_STORE_R1 M3).
        let mut saved = None;
        let mut withheld = false;
        if self.has_code(&p.hop)
            && kbd_first
            && p.may_answer_with_stored_secret()
            && !looks_like_second_factor(&p)
            && !names_password(&p)
            && let Some(pl) = self.planned(&p.hop)
        {
            withheld = true;
            // Offered only when a press could send it.
            saved = (pl.plan.external.is_none() && kbd_declined(&pl.plan.id).is_none())
                .then(|| pl.plan.label.clone());
        }
        if withheld {
            note = Some(
                "The saved password wasn't sent by itself: this question may be for the one-time code."
                    .to_string(),
            );
        } else if secret_question {
            match self.try_release(&p, kbd_first).await {
                Ok(secret) => {
                    if let Some(k) = key_files {
                        self.note(NoteLevel::Warn, k);
                    }
                    return if tag == PromptKindTag::Password {
                        Answer::Secret(secret)
                    } else {
                        Answer::Responses(vec![secret])
                    };
                }
                Err(Unsent::Type(n)) => note = n,
                Err(Unsent::End) => return Answer::Cancel,
            }
        }
        if note.is_none() && p.attempt > 1 {
            let rejected = self.state().stored_rejected.get(&p.hop.index).cloned();
            note = Some(match rejected {
                Some(label) if tag == PromptKindTag::Password => {
                    match self.planned(&p.hop).and_then(|pl| pl.plan.external) {
                        Some(kind) => crate::manager::refused_text(kind, &label),
                        None => rejected_text(&label),
                    }
                }
                _ => format!(
                    "The server didn't accept that. Attempt {} of {MAX_ATTEMPTS}.",
                    p.attempt
                ),
            });
        }
        let mut login = self.offered_for(&p, kbd_first).map(LoginOffer::of);
        let mut offer = self.remember_offer(&p, kbd_first);
        // Plain words for the common case: the password was changed on the server. Only on the card right after the
        // saved password was refused; a later one keeps "The server didn't accept that" (then it was the typed one).
        let saved_just_refused = p.attempt == 1
            || (p.attempt == 2 && self.state().stored_rejected.contains_key(&p.hop.index));
        if matches!(offer, RememberOffer::Update { .. }) && saved_just_refused {
            note = Some(myxterm_vault::remember::refused_text(&p.hop.user));
        }
        if let Some(k) = key_files {
            note = Some(match note {
                Some(n) => format!("{k} {n}"),
                None => k,
            });
        }
        let gap = match &p.kind {
            PromptKind::HostKey { authority, .. } => authority.as_deref(),
            _ => None,
        };
        // A failed certificate of the very authority known_hosts names is never saved over (R1 M6).
        let save = gap
            .is_none_or(myxterm_ssh::AuthorityGap::may_save)
            .then(|| PendingSave {
                hop: p.hop.clone(),
                key: p.host_key.clone(),
                under_authority: gap.is_some(),
            });
        let prompt = p.clone();
        // A password-like question after an ambiguous failure on this hop: does the typed answer equal the stored
        // password? Decided now, used when the outcome is known.
        let probes = tag == PromptKindTag::Password || (kbd_first && p.is_single_secret_question());
        let mut code_row = code_row;
        if code_row.is_some() {
            let more = if !key_known_before(&p) {
                code_row = None;
                let held = self.state().certificate_held.contains_key(&p.hop.index);
                Some(if held {
                    "The one-time code isn't offered: this host's certificate alone isn't enough for it. Type the code."
                } else {
                    "The one-time code isn't offered: this host's key was accepted just now. Type the code."
                })
            } else if self.state().codes.contains_key(&p.hop.index) {
                Some("If that was a fresh code, check this computer's clock: codes depend on it.")
            } else {
                None
            };
            if let Some(more) = more {
                note = Some(match note {
                    Some(n) => format!("{n} {more}"),
                    None => more.into(),
                });
            }
        }
        let reply = loop {
            let code = (code_row.is_some() || saved.is_some()).then(|| CodeOffer {
                target: code_row
                    .as_ref()
                    .map(|_| format!("{}@{}", p.hop.user, p.hop.host))
                    .unwrap_or_default(),
                available_at: code_row
                    .as_ref()
                    .and_then(|r| myxterm_vault::otp::available_at(r, unix_now())),
                saved: saved.clone(),
            });
            let ask = Ask::Ssh(Box::new(p.clone()));
            let reply = self
                .ask_with(ask, note.take(), offer.clone(), code, login.clone())
                .await;
            match reply {
                Reply::UseOffered { always } if login.take().is_some() => {
                    {
                        let mut st = self.state();
                        (st.took_offered, st.took_always) = (true, always);
                    }
                    match self.try_release(&p, kbd_first).await {
                        Ok(secret) => {
                            if always {
                                self.hold_offered(&p);
                            }
                            return if tag == PromptKindTag::Password {
                                Answer::Secret(secret)
                            } else {
                                Answer::Responses(vec![secret])
                            };
                        }
                        Err(Unsent::End) => return Answer::Cancel,
                        Err(Unsent::Type(n)) => {
                            // Nothing of it was sent: this hop is again one without a login of its own.
                            note = n;
                            self.state().took_offered = false;
                            offer = self.remember_offer(&p, kbd_first);
                        }
                    }
                }
                Reply::UseOffered { .. } => return Answer::Cancel,
                Reply::FillCode(pressed) => {
                    let Some(row) = &code_row else {
                        return Answer::Cancel;
                    };
                    match self.take_code(&p, &row.id, pressed).await {
                        Ok(code) => return Answer::Responses(vec![code]),
                        Err(NoCode::Wait(_)) => {
                            note = Some(
                                "The current code was used already or is about to change. The next one can be filled in a moment."
                                    .into(),
                            );
                        }
                        Err(why) => {
                            note = Some(no_code_text(&why));
                            code_row = None;
                        }
                    }
                }
                Reply::SendSaved if saved.take().is_some() => {
                    match self.try_release(&p, kbd_first).await {
                        Ok(secret) => return Answer::Responses(vec![secret]),
                        Err(Unsent::Type(n)) => note = n,
                        Err(Unsent::End) => return Answer::Cancel,
                    }
                }
                Reply::SendSaved => return Answer::Cancel,
                r => break r,
            }
        };
        if probes {
            let typed = match &reply {
                Reply::Answer(Answer::Secret(s)) | Reply::AnswerAndRemember(Answer::Secret(s)) => {
                    Some(s)
                }
                Reply::Answer(Answer::Responses(r))
                | Reply::AnswerAndRemember(Answer::Responses(r))
                    if r.len() == 1 =>
                {
                    Some(&r[0])
                }
                _ => None,
            };
            if let Some(pr) = self.state().probe.as_mut()
                && pr.hop == prompt.hop.index
            {
                pr.matched = typed.is_some_and(|t| same_secret(t, &pr.secret));
            }
        }
        match reply {
            Reply::AnswerAndRemember(a) => {
                match &a {
                    Answer::Secret(s) if tag == PromptKindTag::Password => {
                        self.hold(&prompt, s, &offer)
                    }
                    Answer::Responses(r)
                        if tag == PromptKindTag::KeyboardInteractive && r.len() == 1 =>
                    {
                        self.hold(&prompt, &r[0], &offer)
                    }
                    _ => {}
                }
                a
            }
            Reply::Answer(a) => a,
            Reply::TrustAndSave if tag == PromptKindTag::HostKey => {
                self.state().pending_save.extend(save);
                Answer::AcceptHostKey
            }
            _ => Answer::Cancel,
        }
    }

    fn allow_retry(&self, _hop: &HopLabel, kind: PromptKindTag, failed_attempts: u32) -> bool {
        // A fresh answer typed in a card, never a re-send (a released secret is never offered twice: attempt 2+
        // never releases). The engine caps attempts at MAX_ATTEMPTS.
        kind != PromptKindTag::HostKey && failed_attempts < MAX_ATTEMPTS
    }

    fn outcome(&self, hop: &HopLabel, kind: PromptKindTag, outcome: AuthOutcome) {
        // An ambiguous keyboard-interactive failure, then a sign-in with a typed password equal to the stored one:
        // the stored password was right, so it answers the password question again.
        let lifted = {
            let mut st = self.state();
            match st.probe.as_mut() {
                Some(pr)
                    if pr.hop == hop.index
                        && matches!(
                            kind,
                            PromptKindTag::Password | PromptKindTag::KeyboardInteractive
                        ) =>
                {
                    if outcome == AuthOutcome::Rejected {
                        pr.matched = false;
                        None
                    } else if pr.matched {
                        st.probe.take()
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(pr) = lifted
            && kbd_declined(&pr.id) == Some(Decline::Ambiguous)
        {
            clear_kbd_declined(&pr.id);
            self.note(
                NoteLevel::Info,
                format!(
                    "You signed in with the same password as \"{}\": it answers the password question again from the next connection.",
                    pr.label
                ),
            );
        }
        let rejected = {
            let mut st = self.state();
            if let Some(r) = st.remembering.as_mut()
                && r.hop == hop.index
                && r.kind == kind
            {
                if outcome == AuthOutcome::Rejected {
                    // A wrong typed password is wiped, never stored.
                    st.remembering = None;
                } else {
                    r.accepted = true;
                }
            }
            if outcome != AuthOutcome::Rejected
                && matches!(
                    kind,
                    PromptKindTag::Password | PromptKindTag::KeyboardInteractive
                )
            {
                // What this hop asks next is another factor, not a refused password's second try.
                st.stored_rejected.remove(&hop.index);
            }
            let ours = st
                .in_flight
                .as_ref()
                .is_some_and(|f| f.hop == hop.index && f.kind == kind);
            if !ours {
                return;
            }
            let Some(mut f) = st.in_flight.take() else {
                return;
            };
            let manager = f.manager.take();
            if outcome != AuthOutcome::Rejected {
                drop(st);
                if let Some((_, turn)) = manager {
                    if f.again {
                        if let Some(vault) = &self.vault {
                            vault.lift_rejected(&f.id);
                        }
                        clear_kbd_declined(&f.id);
                    }
                    turn.accepted();
                }
                if f.asked
                    && let Some(vault) = self.vault.clone()
                {
                    // A file write: not on the runtime's workers.
                    let write = move || vault.accepted(&f.id);
                    match tokio::runtime::Handle::try_current() {
                        Ok(rt) => drop(rt.spawn_blocking(write)),
                        Err(_) => write(),
                    }
                }
                return;
            }
            if f.kind == PromptKindTag::KeyboardInteractive {
                // Keyboard-interactive questions are server-chosen: the stored password may have gone to a question
                // that wasn't the password (a one-time code asked first), or another answer of the attempt was
                // wrong. Either way it is never used for keyboard-interactive again in this run (no lockout loop on
                // reconnect), and it isn't marked rejected for the password method, where it may well be right.
                let why = if f.answered_after == 0 {
                    // Refused at once: the next card says so and offers to update this credential.
                    st.stored_rejected.insert(hop.index, f.label.clone());
                    st.replaceable.insert(hop.index);
                    st.refused.insert(hop.index);
                    Decline::Refused
                } else {
                    if let Some(secret) = f.kept.take() {
                        st.probe = Some(Probe {
                            hop: hop.index,
                            id: f.id.clone(),
                            label: f.label.clone(),
                            secret,
                            matched: false,
                        });
                    }
                    Decline::Ambiguous
                };
                drop(st);
                kbd_declined_set().insert(f.id.clone(), why);
                match manager {
                    // Marked first: the tabs that wait for this one look right after.
                    Some((kind, turn)) if why == Decline::Refused => {
                        turn.refused();
                        self.note(
                            NoteLevel::Warn,
                            crate::manager::refused_text(kind, &f.label),
                        );
                    }
                    _ => self.note(NoteLevel::Warn, kbd_failed_text(&f.label, f.answered_after)),
                }
                return;
            }
            st.stored_rejected.insert(hop.index, f.label.clone());
            st.replaceable.insert(hop.index);
            st.refused.insert(hop.index);
            (f, manager)
        };
        let (rejected, manager) = rejected;
        if let Some(vault) = &self.vault {
            // Edited meanwhile, the session's login may hold the new server's password, which this one never saw.
            if self.planned(hop).is_none_or(|p| p.plan.still.holds()) {
                vault.mark_rejected(&rejected.id);
            }
            let text = match &manager {
                Some((kind, _)) => crate::manager::refused_text(*kind, &rejected.label),
                None => rejected_text(&rejected.label),
            };
            self.note(NoteLevel::Warn, text);
        }
        // Marked first: the tabs that wait for this one look right after.
        if let Some((_, turn)) = manager {
            turn.refused();
        }
    }

    fn notice(&self, hop: &HopLabel, notice: Notice) {
        match notice {
            Notice::Banner(text) => self.send(Request::Banner {
                hop: hop.clone(),
                text,
            }),
            Notice::AgentSigning { fingerprint } => {
                self.progress(hop.clone(), Step::AgentSigning { fingerprint })
            }
            Notice::AgentDone => self.progress(hop.clone(), Step::Authenticating),
            Notice::KeyFileUnavailable { name, problem } => self
                .state()
                .key_files_unavailable
                .entry(hop.index)
                .or_default()
                .push((name, problem)),
            Notice::HostCertificateHeld(why) => {
                self.state()
                    .certificate_held
                    .insert(hop.index, why.to_string());
            }
            Notice::HostCertificateNotUsed(why) => self.note(
                NoteLevel::Warn,
                format!(
                    "{} presented a certificate that doesn't count: {why}. Its key is the recorded one, so the connection goes on.",
                    hop.host
                ),
            ),
            Notice::AgentChannelRefused => self.note(
                NoteLevel::Info,
                format!(
                    "{} asked for the keys in your SSH agent and was refused: agent forwarding is off in this session.",
                    hop.host
                ),
            ),
            Notice::CertificateRefused(c) => self.certificate(hop, c.refused_text()),
            Notice::CertificateNotUsed { name, problem } => self.certificate(
                hop,
                format!("The certificate {name} wasn't used: {}.", problem.phrase()),
            ),
            Notice::Phase(phase) => {
                let step = match phase {
                    ConnectPhase::Connecting => Step::Connecting,
                    ConnectPhase::KeyExchange => Step::KeyExchange,
                    ConnectPhase::Authenticating => Step::Authenticating,
                    ConnectPhase::Authenticated => Step::Authenticated,
                };
                if phase == ConnectPhase::Authenticating {
                    // The key exchange with this hop's key is verified: a "Trust and save" can be written now.
                    self.save_host_keys(hop);
                }
                if phase == ConnectPhase::Authenticated {
                    if let Some(c) = self.take_certificates(hop.index) {
                        self.note(NoteLevel::Warn, c);
                    }
                    // Only now is a remembered password known to be right: store it.
                    self.store_remembered(hop);
                    let mut st = self.state();
                    // Signed in some other way: a typed database password isn't needed any more.
                    st.settled.remove(&hop.index);
                    if st.probe.as_ref().is_some_and(|p| p.hop == hop.index) {
                        st.probe = None;
                    }
                }
                self.progress(hop.clone(), step);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Hop, Target};
    use myxterm_vault::{Credential, Kind, MemoryStore, Secret as VaultSecret};

    const CANARY: &str = "CANARY-unit-4b1d";

    /// A store whose write waits until the test lets it go (a keychain dialog nobody answers yet).
    struct StuckVault(Mutex<Option<std::sync::mpsc::Receiver<()>>>);

    impl Vault for StuckVault {
        fn release_to(
            &self,
            id: &str,
            _: &Destination<'_>,
        ) -> Result<Release, myxterm_vault::Error> {
            Err(myxterm_vault::Error::NotFound(id.into()))
        }
        fn mark_rejected(&self, _: &str) {}
        fn remember(&self, held: Held) -> Result<(String, String), myxterm_vault::Error> {
            drop(held);
            if let Some(rx) = self.0.lock().unwrap().take() {
                rx.recv().ok();
            }
            Ok(("c1".into(), "ops@db1".into()))
        }
    }

    /// BUG-019: a remembered password's store write that doesn't answer is reported as slow (once) and still
    /// delivers its result when it finishes; nothing waits on it without saying so.
    #[test]
    fn a_stuck_store_write_is_reported_slow_and_still_finishes() {
        let (go, wait) = std::sync::mpsc::channel();
        let vault: Arc<dyn Vault> = Arc::new(StuckVault(Mutex::new(Some(wait))));
        let held = Held::new(
            myxterm_vault::Secret::from_slice(CANARY.as_bytes()),
            Some("ops"),
            "db1.lab.example",
            "ops@db1",
            false,
        );
        let slow = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let s2 = slow.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            go.send(()).unwrap();
        });
        let r = remember_blocking(
            &vault,
            held,
            std::time::Duration::from_millis(50),
            move || {
                s2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            },
        );
        releaser.join().unwrap();
        assert_eq!(slow.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(r, Ok(("c1".into(), "ops@db1".into())));
        assert!(!store_slow_text("macOS Keychain").contains(CANARY));
    }

    #[test]
    fn a_store_that_panics_reports_an_error_instead_of_hanging() {
        struct Boom;
        impl Vault for Boom {
            fn release_to(
                &self,
                id: &str,
                _: &Destination<'_>,
            ) -> Result<Release, myxterm_vault::Error> {
                Err(myxterm_vault::Error::NotFound(id.into()))
            }
            fn mark_rejected(&self, _: &str) {}
            fn remember(&self, _: Held) -> Result<(String, String), myxterm_vault::Error> {
                panic!("keychain crashed")
            }
        }
        let vault: Arc<dyn Vault> = Arc::new(Boom);
        let held = Held::new(
            myxterm_vault::Secret::from_slice(b"x"),
            None,
            "h.example",
            "h",
            false,
        );
        let r = remember_blocking(&vault, held, STORE_SLOW, || panic!("not slow: dead"));
        assert!(r.is_err());
    }

    fn prompt(index: usize, count: usize, attempt: u32) -> Prompt {
        Prompt {
            hop: HopLabel {
                index,
                count,
                host: "db.lab".into(),
                port: 22,
                user: "root".into(),
            },
            kind: PromptKind::Password,
            attempt,
            host_key: HostKey::from_openssh(
                "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIIM8/1OxuVJfoJwfOegTJmVYKog1p11Ojnp0PmCJDhdF",
            )
            .unwrap(),
            host_key_status: Some(HostKeyStatus::Known),
            host_key_first_use: false,
            after_partial_success: false,
        }
    }

    type Store = Arc<Mutex<CredentialStore<MemoryStore>>>;

    fn setup(tag: &str) -> (Arc<UiBroker>, mpsc::Receiver<Request>, Store) {
        let dir =
            std::env::temp_dir().join(format!("myxterm-sshterm-unit-{}-{tag}", std::process::id()));
        let mut store = CredentialStore::load(dir.join("c.toml"), MemoryStore::new()).unwrap();
        let mut c = Credential::new("db-root", Kind::Password);
        c.hosts = vec!["db.lab".into()];
        let id = store
            .add(c, &VaultSecret::from(CANARY.to_string()))
            .unwrap();
        let store = Arc::new(Mutex::new(store));
        let t = Target::new(
            Hop::new("db.lab", 22, "root"),
            vec!["/nonexistent/kh".into()],
        );
        let plan = CredentialPlan {
            still: Default::default(),
            id,
            label: "db-root".into(),
            username: None,
            require_presence: false,
            unproven: false,
            external: None,
        };
        let (b, rx) = UiBroker::new(&t, Some(plan), Some(store.clone()));
        (b, rx, store)
    }

    /// A pane that answers the next card with Cancel and returns its note.
    fn cancel_next(mut rx: mpsc::Receiver<Request>) -> std::thread::JoinHandle<Option<String>> {
        std::thread::spawn(move || {
            loop {
                match rx.blocking_recv()? {
                    Request::Card(c) => {
                        let n = c.note.clone();
                        c.answer(Reply::Answer(Answer::Cancel));
                        return n;
                    }
                    _ => continue,
                }
            }
        })
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// OTP-001: only a key trusted before this connection counts; pinned, replaced and just accepted ones don't.
    #[test]
    fn a_code_needs_a_key_known_before() {
        let mut p = prompt(0, 1, 1);
        p.host_key_first_use = false;
        for (status, known) in [
            (Some(HostKeyStatus::Known), true),
            (Some(HostKeyStatus::AcceptedFirstUse), false),
            (Some(HostKeyStatus::JustReplaced), false),
            (Some(HostKeyStatus::Pinned), false),
            (Some(HostKeyStatus::Certified), true),
            (Some(HostKeyStatus::CertifiedUnproven), false),
            (None, false),
        ] {
            p.host_key_status = status;
            assert_eq!(key_known_before(&p), known, "{status:?}");
        }
        p.host_key_status = Some(HostKeyStatus::Known);
        p.host_key_first_use = true;
        assert!(!key_known_before(&p));
    }

    /// BUG-056: a configured key file that couldn't be used is named on the hop's password card, once.
    #[test]
    fn unusable_key_file_is_named_on_the_password_card() {
        let rt = rt();
        let t = Target::new(
            Hop::new("db.lab", 22, "root"),
            vec!["/nonexistent/kh".into()],
        );
        let (b, rx) = UiBroker::new(&t, None, None);
        let hop = prompt(0, 1, 1).hop;
        b.notice(
            &hop,
            Notice::KeyFileUnavailable {
                name: "mxqa_ed25519".into(),
                problem: KeyFileProblem::NotFound,
            },
        );
        let pane = cancel_next(rx);
        assert!(matches!(
            rt.block_on(b.prompt(prompt(0, 1, 1))),
            Answer::Cancel
        ));
        let note = pane.join().unwrap().expect("a note on the card");
        assert_eq!(
            note,
            "Key file mxqa_ed25519 wasn't found; the server asks for a password instead."
        );
        assert!(b.state().key_files_unavailable.is_empty(), "said once");
    }

    #[test]
    fn the_connected_note_names_legacy_algorithms_in_use_or_suggests_turning_them_off() {
        assert_eq!(legacy_note(false, Some(&[])), None);
        let used = vec!["MAC hmac-sha1".to_string()];
        assert!(
            legacy_note(true, Some(&used))
                .unwrap()
                .contains("in use on this connection: MAC hmac-sha1")
        );
        // SHA-1 RSA signatures of a key are reported even when only that switch is set.
        assert!(legacy_note(false, Some(&used)).is_some());
        assert!(
            legacy_note(true, Some(&[]))
                .unwrap()
                .contains("turn them off")
        );
    }

    #[test]
    fn secrets_compare_by_content_and_failure_notes_never_blame_a_right_password() {
        let s = |t: &str| Secret::new(t);
        assert!(same_secret(&s("abc"), &s("abc")));
        assert!(!same_secret(&s("abc"), &s("abd")));
        assert!(!same_secret(&s("abc"), &s("abcd")));
        assert!(same_secret(&s(""), &s("")));
        // Refused at once: says so plainly. After further answers: no blame, no "update it in Credentials".
        assert!(kbd_failed_text("lab", 0).contains("refused the stored password"));
        for n in [1, 2] {
            let t = kbd_failed_text("lab", n);
            assert!(t.contains("doesn't say which answer was wrong"), "{t}");
            assert!(!t.contains("Credentials") && !t.contains("refused"), "{t}");
        }
        assert!(kbd_failed_text("lab", 1).contains("1 more question."));
    }

    #[test]
    fn key_files_text_lists_every_file() {
        let t = key_files_text(
            &[
                ("a".into(), KeyFileProblem::NotFound),
                ("b\u{1b}[2J".into(), KeyFileProblem::Unreadable),
            ],
            PromptKindTag::KeyboardInteractive,
        );
        assert_eq!(
            t,
            "Key file a wasn't found; key file b[2J couldn't be read; signing in continues with the server's questions."
        );
    }

    #[test]
    fn released_at_most_once_per_connection() {
        let rt = rt();
        let (b, rx, _store) = setup("once");
        match rt.block_on(b.prompt(prompt(0, 1, 1))) {
            Answer::Secret(s) => assert_eq!(s.expose(), CANARY),
            other => panic!("expected a release, got {other:?}"),
        }
        b.outcome(
            &prompt(0, 1, 1).hop,
            PromptKindTag::Password,
            AuthOutcome::Accepted,
        );
        // Even another first-attempt prompt on the same connection never gets it again.
        let pane = cancel_next(rx);
        assert!(matches!(
            rt.block_on(b.prompt(prompt(0, 1, 1))),
            Answer::Cancel
        ));
        let note = pane.join().unwrap().unwrap();
        assert!(note.contains("already used on this connection"), "{note}");
        assert!(!note.contains(CANARY));
        assert!(!format!("{b:?}").contains(CANARY));
    }

    #[test]
    fn never_for_jump_hops_or_retries() {
        let rt = rt();
        for (tag, p) in [("jump", prompt(0, 2, 1)), ("retry", prompt(0, 1, 2))] {
            let (b, rx, _store) = setup(tag);
            let pane = cancel_next(rx);
            assert!(
                matches!(rt.block_on(b.prompt(p)), Answer::Cancel),
                "{tag}: went to the card"
            );
            let _ = pane.join();
        }
    }

    #[test]
    fn rejected_release_is_marked_in_the_vault() {
        let rt = rt();
        let (b, mut rx, store) = setup("rejected");
        let p = prompt(0, 1, 1);
        let hop = p.hop.clone();
        assert!(matches!(rt.block_on(b.prompt(p)), Answer::Secret(_)));
        b.outcome(&hop, PromptKindTag::Password, AuthOutcome::Rejected);
        let id = b.plan.target.as_ref().unwrap().id.clone();
        assert!(store.lock().unwrap().is_rejected(&id));
        assert!(
            b.allow_retry(&hop, PromptKindTag::Password, 1),
            "manual card follows"
        );
        assert!(!b.allow_retry(&hop, PromptKindTag::HostKey, 1));
        match rx.try_recv() {
            Ok(Request::Note(n)) => assert!(n.text.contains("was rejected")),
            other => panic!("expected the rejected note, got {other:?}"),
        }
        // The retry is a card with the reason in plain words, never the stored secret.
        let pane = cancel_next(rx);
        assert!(matches!(
            rt.block_on(b.prompt(prompt(0, 1, 2))),
            Answer::Cancel
        ));
        assert_eq!(
            pane.join().unwrap().unwrap(),
            "The saved password for root was refused. Type the new password."
        );
    }

    /// The pane's side of one card: answers it with `reply(card)` and hands back what the card showed.
    fn answer_next(
        mut rx: mpsc::Receiver<Request>,
        reply: impl FnOnce(&Card) -> Reply + Send + 'static,
    ) -> std::thread::JoinHandle<(Option<String>, RememberOffer, mpsc::Receiver<Request>)> {
        std::thread::spawn(move || {
            loop {
                match rx.blocking_recv() {
                    Some(Request::Card(c)) => {
                        let seen = (c.note.clone(), c.remember.clone());
                        let r = reply(&c);
                        c.answer(r);
                        return (seen.0, seen.1, rx);
                    }
                    Some(_) => continue,
                    None => panic!("no card"),
                }
            }
        })
    }

    fn typed(pw: &str, tick: bool) -> Reply {
        let a = Answer::Secret(Secret::new(pw));
        if tick {
            Reply::AnswerAndRemember(a)
        } else {
            Reply::Answer(a)
        }
    }

    /// The password was changed on the server: the stored one is refused, the card offers "Update the saved
    /// password" (ticked) for the same credential, and after the hop signed in with the typed one the credential's
    /// secret is replaced in place: same id, no new credential, rejected mark cleared, a short note.
    #[test]
    fn a_refused_saved_password_is_updated_in_place_after_signing_in() {
        let rt = rt();
        let (b, rx, store) = setup("update");
        let id = b.plan.target.as_ref().unwrap().id.clone();
        let hop = prompt(0, 1, 1).hop;
        assert!(matches!(
            rt.block_on(b.prompt(prompt(0, 1, 1))),
            Answer::Secret(_)
        ));
        b.outcome(&hop, PromptKindTag::Password, AuthOutcome::Rejected);
        let pane = answer_next(rx, |_| typed("new-pw-42", true));
        match rt.block_on(b.prompt(prompt(0, 1, 2))) {
            Answer::Secret(s) => assert_eq!(s.expose(), "new-pw-42"),
            other => panic!("expected the typed answer, got {other:?}"),
        }
        let (note, offer, mut rx) = pane.join().unwrap();
        assert_eq!(
            note.as_deref(),
            Some("The saved password for root was refused. Type the new password.")
        );
        assert_eq!(
            offer,
            RememberOffer::Update {
                credential: id.clone(),
                label: "db-root".into(),
                store: "system keychain".into(),
                ticked: true,
            }
        );
        // Nothing is written before the server accepted it and the hop signed in.
        assert!(store.lock().unwrap().is_rejected(&id));
        b.outcome(&hop, PromptKindTag::Password, AuthOutcome::Accepted);
        assert!(store.lock().unwrap().is_rejected(&id));
        b.notice(&hop, Notice::Phase(ConnectPhase::Authenticated));
        let mut notes = Vec::new();
        while let Ok(r) = rx.try_recv() {
            match r {
                Request::Note(n) => notes.push(n.text),
                Request::Remembered { .. } => panic!("an update never assigns a new credential"),
                _ => {}
            }
        }
        assert!(
            notes
                .iter()
                .any(|n| n.starts_with("Saved password updated")),
            "{notes:?}"
        );
        let s = store.lock().unwrap();
        assert_eq!(s.list().len(), 1, "no duplicate credential");
        assert!(
            !s.is_rejected(&id),
            "the rejected mark went with the old secret"
        );
        let rel = s
            .release_to(
                &id,
                &Destination {
                    user: None,
                    host: "db.lab",
                    encrypted: true,
                    prod: false,
                    exact_scope: false,
                    confirmed: false,
                    in_band: false,
                },
            )
            .unwrap();
        assert_eq!(rel.secret.expose(), b"new-pw-42");
    }

    /// A refused typed password is wiped, never stored: the old secret stays, still marked; nothing new is created.
    /// Unticked, nothing is stored either.
    #[test]
    fn a_failed_sign_in_or_an_unticked_box_stores_nothing() {
        let rt = rt();
        for (tag, tick, accepted) in [("upd-wrong", true, false), ("upd-unticked", false, true)] {
            let (b, rx, store) = setup(tag);
            let id = b.plan.target.as_ref().unwrap().id.clone();
            let hop = prompt(0, 1, 1).hop;
            let _ = rt.block_on(b.prompt(prompt(0, 1, 1)));
            b.outcome(&hop, PromptKindTag::Password, AuthOutcome::Rejected);
            let pane = answer_next(rx, move |_| typed("typed-x", tick));
            let _ = rt.block_on(b.prompt(prompt(0, 1, 2)));
            let (_, _, mut rx) = pane.join().unwrap();
            b.outcome(
                &hop,
                PromptKindTag::Password,
                if accepted {
                    AuthOutcome::Accepted
                } else {
                    AuthOutcome::Rejected
                },
            );
            b.notice(&hop, Notice::Phase(ConnectPhase::Authenticated));
            while let Ok(r) = rx.try_recv() {
                if let Request::Note(n) = r {
                    assert!(!n.text.starts_with("Saved password updated"), "{tag}");
                }
            }
            let s = store.lock().unwrap();
            assert_eq!(s.list().len(), 1, "{tag}");
            assert!(s.is_rejected(&id), "{tag}: still marked");
            assert!(matches!(
                s.release_to(
                    &id,
                    &Destination {
                        user: None,
                        host: "db.lab",
                        encrypted: true,
                        prod: false,
                        exact_scope: false,
                        confirmed: false,
                        in_band: false,
                    },
                ),
                Err(myxterm_vault::Error::Rejected(_))
            ));
        }
    }

    /// Marked rejected earlier in this run (another tab, a reconnect): the first card already offers the update; on
    /// a PROD session it starts unticked.
    #[test]
    fn a_credential_marked_earlier_offers_the_update_on_the_first_card_unticked_on_prod() {
        let rt = rt();
        for prod in [false, true] {
            let (b, rx, store) = setup(if prod { "upd-prod" } else { "upd-early" });
            let id = b.plan.target.as_ref().unwrap().id.clone();
            store.lock().unwrap().mark_rejected(&id);
            let b = if prod {
                let t = Target::new(
                    Hop::new("db.lab", 22, "root"),
                    vec!["/nonexistent/kh".into()],
                );
                let plan = b.plan.target.clone();
                drop(rx);
                let (b, rx) = UiBroker::with_sign_in(
                    &t,
                    SignIn {
                        target: plan,
                        prod: true,
                        ..SignIn::default()
                    },
                    Some(store.clone()),
                );
                (b, rx)
            } else {
                (b, rx)
            };
            let (b, rx) = b;
            let pane = answer_next(rx, |_| Reply::Answer(Answer::Cancel));
            assert!(matches!(
                rt.block_on(b.prompt(prompt(0, 1, 1))),
                Answer::Cancel
            ));
            let (note, offer, _) = pane.join().unwrap();
            assert_eq!(
                note.as_deref(),
                Some("The saved password for root was refused. Type the new password.")
            );
            assert!(
                matches!(&offer, RememberOffer::Update { credential, ticked, .. } if *credential == id && *ticked == !prod),
                "{offer:?}"
            );
        }
    }

    /// A broker whose target has no credential, but another session's is offered (issue #539).
    fn offering(
        tag: &str,
        change: impl FnOnce(&mut SignIn),
    ) -> (Arc<UiBroker>, mpsc::Receiver<Request>, Store, String) {
        let (b, _rx, store) = setup(tag);
        let mut plan = b.plan.target.clone().unwrap();
        plan.username = Some("root".into());
        let id = plan.id.clone();
        let t = Target::new(
            Hop::new("db.lab", 22, "root"),
            vec!["/nonexistent/kh".into()],
        );
        let mut sign_in = SignIn {
            offered: Some(OfferedLogin {
                plan,
                from: "db 1".into(),
                prod: false,
            }),
            remember: vec![RememberSlot {
                hop: 0,
                host: "db.lab".into(),
                port: 22,
                user: "root".into(),
                session: "s-2".into(),
                made_for: "there".into(),
                target: true,
            }],
            ..SignIn::default()
        };
        change(&mut sign_in);
        let (b, rx) = UiBroker::with_sign_in(&t, sign_in, Some(store.clone()));
        (b, rx, store, id)
    }

    fn login_of(card: &Card) -> Option<LoginOffer> {
        card.login.clone()
    }

    #[test]
    fn another_sessions_login_is_named_and_goes_out_only_after_the_press() {
        let rt = rt();
        // Named, and the typed answer is what goes out.
        let (b, rx, _store, _) = offering("offer-typed", |_| {});
        let pane = answer_next(rx, |c| {
            assert_eq!(
                login_of(c),
                Some(LoginOffer {
                    label: "db-root".into(),
                    from: "db 1".into(),
                    unproven: false,
                })
            );
            typed("typed-pw", false)
        });
        match rt.block_on(b.prompt(prompt(0, 1, 1))) {
            Answer::Secret(s) => assert_eq!(s.expose(), "typed-pw"),
            other => panic!("{other:?}"),
        }
        drop(pane.join().unwrap());
        // An imported one that no server took yet: the card is told, as there is no other question (VAULT-103).
        let (b, rx, _store, _) = offering("offer-unproven", |s| {
            s.offered.as_mut().unwrap().plan.unproven = true
        });
        let pane = answer_next(rx, |c| {
            assert!(login_of(c).is_some_and(|l| l.unproven));
            typed("typed-pw", false)
        });
        rt.block_on(b.prompt(prompt(0, 1, 1)));
        drop(pane.join().unwrap());
        // Pressed: the login, once the server took it, becomes the session's only with the box ticked.
        for always in [false, true] {
            let (b, rx, store, id) = offering(&format!("offer-use-{always}"), |_| {});
            let pane = answer_next(rx, move |_| Reply::UseOffered { always });
            match rt.block_on(b.prompt(prompt(0, 1, 1))) {
                Answer::Secret(s) => assert_eq!(s.expose(), CANARY),
                other => panic!("{other:?}"),
            }
            let (_, _, mut rx) = pane.join().unwrap();
            let hop = prompt(0, 1, 1).hop;
            b.outcome(&hop, PromptKindTag::Password, AuthOutcome::Accepted);
            b.notice(&hop, Notice::Phase(ConnectPhase::Authenticated));
            let mut assigned = Vec::new();
            while let Ok(r) = rx.try_recv() {
                if let Request::Remembered {
                    session,
                    made_for,
                    credential,
                    ..
                } = r
                {
                    assigned.push((session, made_for, credential));
                }
            }
            let want = always.then(|| ("s-2".to_string(), "there".to_string(), id));
            assert_eq!(assigned, Vec::from_iter(want));
            assert_eq!(
                store.lock().unwrap().list().len(),
                1,
                "nothing stored twice"
            );
        }
    }

    /// The card was built from what the record said then; the press is checked against what it says now.
    #[test]
    fn a_login_that_lost_this_host_under_the_card_stays_here() {
        let rt = rt();
        let (b, rx, store, id) = offering("offer-host-gone", |_| {});
        let pane = answer_next(rx, move |c| {
            assert!(login_of(c).is_some());
            let mut store = store.lock().unwrap();
            let mut record = store.details(&id).unwrap();
            record.hosts = vec!["other.lab".into()];
            store.update(&id, record).unwrap();
            Reply::UseOffered { always: true }
        });
        let next = std::thread::spawn(move || {
            let (_, _, rx) = pane.join().unwrap();
            let last = answer_next(rx, |c| {
                assert_eq!(login_of(c), None);
                assert!(c.note.is_some(), "why");
                typed("typed-pw", false)
            });
            drop(last.join().unwrap());
        });
        match rt.block_on(b.prompt(prompt(0, 1, 1))) {
            Answer::Secret(s) => assert_eq!(s.expose(), "typed-pw"),
            other => panic!("{other:?}"),
        }
        next.join().unwrap();
    }

    #[test]
    fn on_prod_the_press_is_asked_once_more() {
        let rt = rt();
        for (tag, change) in [
            (
                "offer-prod-here",
                (|s: &mut SignIn| s.prod = true) as fn(&mut SignIn),
            ),
            ("offer-prod-there", |s| {
                s.offered.as_mut().unwrap().prod = true
            }),
        ] {
            for (yes, always) in [(false, false), (true, false), (true, true), (false, true)] {
                let (b, rx, _store, _) = offering(&format!("{tag}-{yes}-{always}"), change);
                let pane = answer_next(rx, move |_| Reply::UseOffered { always });
                let next = std::thread::spawn(move || {
                    let (_, _, rx) = pane.join().unwrap();
                    let asked = answer_next(rx, move |c| {
                        assert!(
                            matches!(&c.ask, Ask::ConfirmRelease { credential, becomes_own, .. }
                                if credential == "db-root" && *becomes_own == always),
                            "the question names what the yes does"
                        );
                        Reply::Confirm(yes)
                    });
                    let (_, _, rx) = asked.join().unwrap();
                    // After a No the card for typing comes back, without the login and with its box.
                    (!yes).then(|| {
                        let last = answer_next(rx, |c| {
                            assert_eq!(login_of(c), None);
                            assert!(matches!(c.remember, RememberOffer::Offered { .. }));
                            typed("typed-pw", false)
                        });
                        drop(last.join().unwrap());
                    })
                });
                match rt.block_on(b.prompt(prompt(0, 1, 1))) {
                    Answer::Secret(s) => {
                        assert_eq!(s.expose(), if yes { CANARY } else { "typed-pw" })
                    }
                    other => panic!("{other:?}"),
                }
                next.join().unwrap();
            }
        }
    }

    #[test]
    fn another_sessions_login_is_not_named_where_it_could_not_go() {
        let rt = rt();
        let named = |tag: &str, change: fn(&mut SignIn), p: Prompt| {
            let (b, rx, _store, _) = offering(tag, change);
            let (tx, seen) = std::sync::mpsc::channel();
            let pane = answer_next(rx, move |c| {
                tx.send(login_of(c).is_some()).unwrap();
                Reply::Answer(Answer::Cancel)
            });
            rt.block_on(b.prompt(p));
            drop(pane.join().unwrap());
            seen.recv().unwrap()
        };
        assert!(named("offer-yes", |_| {}, prompt(0, 1, 1)));
        assert!(!named("offer-jump", |_| {}, prompt(0, 2, 1)));
        assert!(!named("offer-again", |_| {}, prompt(0, 1, 2)));
        let mut first_use = prompt(0, 1, 1);
        first_use.host_key_first_use = true;
        assert!(!named("offer-new-key", |_| {}, first_use));
        let mut other = prompt(0, 1, 1);
        other.hop.user = "ops".into();
        assert!(!named("offer-user", |_| {}, other));
        let nobody = |s: &mut SignIn| s.offered.as_mut().unwrap().plan.username = None;
        assert!(!named("offer-nobody", nobody, prompt(0, 1, 1)));
        // Nobody there: no card at all, and nothing goes out.
        let (b, _rx, _store, _) = offering("offer-unattended", |_| {});
        let t = Target::new(
            Hop::new("db.lab", 22, "root"),
            vec!["/nonexistent/kh".into()],
        );
        let (b, _rx) = UiBroker::unattended(&t, b.plan.clone(), None);
        assert!(b.plan.offered.is_none());
        assert!(matches!(
            rt.block_on(b.prompt(prompt(0, 1, 1))),
            Answer::Cancel
        ));
    }

    /// The session, or the one whose login it is, was changed while the card was up; or the server refuses it.
    #[test]
    fn a_stale_or_refused_login_of_another_session_leaves_the_typing_card() {
        let rt = rt();
        let stale = |s: &mut SignIn| {
            s.offered.as_mut().unwrap().plan.still = Still::new(|| false);
        };
        let (b, rx, _store, _) = offering("offer-stale", stale);
        let pane = answer_next(rx, |_| Reply::UseOffered { always: true });
        let next = std::thread::spawn(move || {
            let (_, _, rx) = pane.join().unwrap();
            let (note, offer, _) = answer_next(rx, |_| typed("typed-pw", false))
                .join()
                .unwrap();
            (note, offer)
        });
        match rt.block_on(b.prompt(prompt(0, 1, 1))) {
            Answer::Secret(s) => assert_eq!(s.expose(), "typed-pw"),
            other => panic!("{other:?}"),
        }
        let (note, offer) = next.join().unwrap();
        assert_eq!(note, Some(stale_text("db-root")));
        assert!(matches!(offer, RememberOffer::Offered { .. }));

        let (b, rx, store, id) = offering("offer-refused", |_| {});
        let pane = answer_next(rx, |_| Reply::UseOffered { always: true });
        assert!(matches!(
            rt.block_on(b.prompt(prompt(0, 1, 1))),
            Answer::Secret(_)
        ));
        let (_, _, rx) = pane.join().unwrap();
        b.outcome(
            &prompt(0, 1, 1).hop,
            PromptKindTag::Password,
            AuthOutcome::Rejected,
        );
        assert!(store.lock().unwrap().is_rejected(&id));
        let pane = answer_next(rx, |_| Reply::Answer(Answer::Cancel));
        rt.block_on(b.prompt(prompt(0, 1, 2)));
        let (_, offer, _) = pane.join().unwrap();
        // It is another session's: replacing its password takes the person's own tick.
        assert!(
            matches!(&offer, RememberOffer::Update { credential, ticked: false, .. } if *credential == id),
            "{offer:?}"
        );
    }
}
