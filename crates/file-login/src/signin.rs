//! The steps and what is held between them (see the crate's text).

use crate::consent::Consent;
use crate::leftovers::Leftovers;
use crate::target::{Place, Target};
use myxterm_files::ftp_signin::{FtpPassword, FtpVault, LoginName, Remember};
use myxterm_files::{Caps, Event, Files, FtpLogin, FtpSignedIn, FtpStop, FtpWho};
use myxterm_files::{S3Login, S3SignedIn, S3Stop};
use myxterm_s3::BucketName;
use myxterm_sessions::ftp::FtpMode;
use myxterm_tlstrust::pins::{Lookup, PinStore};
use myxterm_tlstrust::{CertInfo, CertPin};
use myxterm_vault::Secret;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

/// What is asked before (or instead of) connecting. Nothing was sent to the server unless it says so.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Nothing runs; connecting starts at the first step.
    Connect { note: Option<Note> },
    /// Nothing on the way is encrypted.
    Plain,
    /// A password or a secret key is needed; `why`: what became of the last one.
    Secret { why: Option<Why> },
    /// The saved credential asks before each use. `imported`: no server has accepted it yet.
    Confirm { label: String, imported: bool },
    /// The certificate of `host` isn't trusted. The login wasn't used. `before`: the connection worked until now, with a
    /// certificate that was; this one can't be trusted from here, only at a connection the user starts.
    Certificate {
        host: String,
        info: Box<CertInfo>,
        before: bool,
    },
    /// It isn't the one that was trusted. The login wasn't used, or (`before`) not any more.
    Changed {
        host: String,
        port: u16,
        pinned: [u8; 32],
        presented: Box<CertInfo>,
        before: bool,
    },
    /// S3: the key works but may not list the buckets. `why`: what was wrong with the last name.
    Bucket { why: Option<String> },
}

/// Why nothing is connected ([`Ask::Connect`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// The saved session was edited while a question was open.
    SessionChanged,
    /// It became PROD while a sign-in was under way.
    NowProd,
    /// The pin file can't be read, so the certificate can't be checked.
    PinsUnreadable { error: String },
    /// A line of it that may have been this server's can't be read.
    PinsDamaged { line: usize },
    /// Another certificate is pinned already: never replaced from here.
    AlreadyPinned,
    /// The user replaced the trusted certificate on the card that compared the two.
    PinReplaced,
    /// `None`: there is no data folder.
    PinNotSaved { error: Option<String> },
    /// Nobody answered for a long time, so what was typed was wiped.
    Expired,
}

/// Why a secret is asked for again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    /// The server refused it. `saved`: it was the session's saved one, which isn't used again until it is updated.
    Refused { reason: String, saved: bool },
    /// The saved one can't be used here, and wasn't.
    Vault { reason: String },
}

/// What to do next.
pub enum Step {
    Ask(Ask),
    /// Start the engine: [`Login::start`].
    Start(Login),
    /// It is over, and there is nothing to ask.
    Failed(String),
}

/// The engine's sign-in, ready to run.
pub enum Login {
    Ftp(Box<FtpLogin>),
    S3(Box<S3Login>),
}

impl Login {
    /// Whether it signs in with a saved credential.
    fn saved(&self) -> bool {
        let p = match self {
            Login::Ftp(l) => match &l.who {
                FtpWho::Password(p) => p,
                FtpWho::Anonymous => return false,
            },
            Login::S3(l) => &l.password,
        };
        matches!(p, FtpPassword::Stored { .. })
    }

    /// Has `wrap` look at everything the engine asks the vault for.
    pub fn guard(mut self, wrap: impl FnOnce(Arc<dyn FtpVault>) -> Arc<dyn FtpVault>) -> Login {
        let v = match &mut self {
            Login::Ftp(l) => &mut l.vault,
            Login::S3(l) => &mut l.vault,
        };
        *v = wrap(v.clone());
        self
    }

    pub fn start(
        self,
        label: impl Into<String>,
        notify: impl Fn(Event) + Send + Sync + 'static,
    ) -> Files {
        match self {
            Login::Ftp(l) => Files::start_ftp_sign_in(*l, label, notify),
            Login::S3(l) => Files::start_s3_sign_in(*l, label, notify),
        }
    }
}

/// A sign-in that worked, whatever the protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedIn {
    pub caps: Caps,
    /// The login name or access key ID the server got.
    pub user: String,
    /// A saved credential is used on a connection without encryption.
    pub unencrypted_credential: bool,
    /// "Remember", when it was ticked: the new credential (id, label), or why nothing was stored.
    pub remembered: Option<Result<(String, String), String>>,
    /// S3: the region requests are really signed for.
    pub region: Option<String>,
}

impl From<FtpSignedIn> for SignedIn {
    fn from(s: FtpSignedIn) -> SignedIn {
        SignedIn {
            caps: s.caps,
            user: s.user,
            unencrypted_credential: s.unencrypted_credential,
            remembered: s.remembered,
            region: None,
        }
    }
}

impl From<S3SignedIn> for SignedIn {
    fn from(s: S3SignedIn) -> SignedIn {
        SignedIn {
            caps: s.caps,
            user: s.user,
            unencrypted_credential: s.unencrypted_credential,
            remembered: s.remembered,
            region: Some(s.region),
        }
    }
}

/// Why a sign-in stopped, or a connection ended, whatever the protocol.
#[derive(Debug)]
pub enum Stop {
    Ftp(FtpStop),
    S3(S3Stop),
}

impl Stop {
    /// One sentence for a status line.
    pub fn reason(&self) -> String {
        match self {
            Stop::Ftp(s) => s.reason(),
            Stop::S3(s) => s.reason(),
        }
    }
}

/// What was typed on the sign-in card, for one attempt. Zeroized on drop.
pub struct Typed {
    /// The login name or access key ID.
    pub user: String,
    /// The password or secret access key.
    pub secret: Secret,
    /// S3: the session token of temporary keys. Never stored.
    pub token: Option<Secret>,
    /// "Remember" is ticked.
    pub remember: bool,
    /// "May be sent unencrypted" is ticked too.
    pub allow_unencrypted: bool,
}

/// "Remember" stored a new credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// The saved session signs in with it from now on.
    Assign {
        session: String,
        credential: String,
        label: String,
    },
    /// The session names another place, login or credential by now: it stays in the store, for no session.
    Unassigned { label: String },
}

/// Where the answers that outlive a connection are kept. `None`: nowhere, so they are asked for again.
#[derive(Debug, Clone, Default)]
pub struct Records {
    /// The certificate pins all protocols share, each under its own scope.
    pub pins: Option<PathBuf>,
    /// Agreements to go on without encryption.
    pub consent: Option<PathBuf>,
}

/// Most buckets whose region is kept.
const MAX_REGIONS: usize = 1000;

/// The key typed on the bucket card, because the one before may be what is wrong. Zeroized on drop.
pub struct Retyped {
    /// The access key ID, where neither the session nor the sign-in card gave one ([`SignIn::knows_user`]).
    pub user: Option<String>,
    pub secret: Secret,
}

/// The sign-in state of one files-only connection.
pub struct SignIn {
    target: Target,
    /// The session was edited meanwhile: used from the next connection on.
    next: Option<Target>,
    signed: Option<SignedIn>,
    /// The connection worked, and nobody has asked for anything since: what ends it now comes by itself.
    worked: bool,
    /// The attempt uses what was typed, not the saved credential.
    by_typed: bool,
    /// The connection was started with a certificate the user trusted.
    pinned: bool,
    /// The question that is open.
    asked: Option<Ask>,
    /// Step 1 was agreed to for this attempt; the value is whether it was as PROD.
    plain_ok: Option<bool>,
    typed: Option<Typed>,
    /// The credential the user agreed to use, for this attempt only.
    confirmed: Option<String>,
    /// The saved credential isn't used any more in this tab, and why.
    credential_off: Option<Why>,
    /// The bucket typed on the card, and whether a server took it: only then is it used again.
    bucket: Option<(BucketName, bool)>,
    /// S3 buckets that are in another region, as the engine told.
    regions: BTreeMap<String, String>,
    leftovers: Leftovers,
    vault: Arc<dyn FtpVault>,
    records: Records,
}

fn copy(s: &Secret) -> Secret {
    Secret::from_slice(s.expose())
}

impl SignIn {
    /// Nothing connects yet: [`SignIn::begin`].
    pub fn new(target: Target, vault: Arc<dyn FtpVault>, records: Records) -> SignIn {
        SignIn {
            target,
            next: None,
            signed: None,
            worked: false,
            by_typed: false,
            pinned: false,
            asked: Some(Ask::Connect { note: None }),
            plain_ok: None,
            typed: None,
            confirmed: None,
            credential_off: None,
            bucket: None,
            regions: BTreeMap::new(),
            leftovers: Leftovers::default(),
            vault,
            records,
        }
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Whether `now`, the saved session as it is by now, leads to where this connection is or was last: the same server,
    /// the same way, bucket and login name (GHSA-46cm-f6wh-mw2h, BUG-314). A session that names nobody means whoever
    /// signed in.
    pub fn is_at(&self, now: &Target) -> bool {
        if !self.target.same_way(now) {
            return false;
        }
        let typed = self.bucket.as_ref().map(|(b, _)| b.as_str());
        if now.bucket() != self.target.bucket()
            && (self.target.bucket().is_some() || now.bucket() != typed)
        {
            return false;
        }
        if now.anonymous() {
            return true;
        }
        let as_saved = now.credential == self.target.credential && now.user == self.target.user;
        // A saved login's own name wins over the session's, as in `user`.
        let named = match now
            .credential
            .as_deref()
            .map(|id| self.vault.login_name(id))
        {
            Some(LoginName::Own(name)) => Some(name),
            Some(LoginName::Unread) => return as_saved,
            Some(LoginName::Sessions) | None => now.user.clone(),
        };
        match (named, self.user()) {
            (None, _) => true,
            (Some(named), Some(user)) => named == user,
            (Some(_), None) => as_saved,
        }
    }

    /// Who is signed in and what the server can do; `None` while not connected.
    pub fn signed(&self) -> Option<&SignedIn> {
        self.signed.as_ref()
    }

    /// The server is known by a certificate the user trusted, not by the computer's own list.
    pub fn pinned(&self) -> bool {
        self.signed.is_some() && self.pinned
    }

    /// S3: the region requests about `dir` (`/bucket/…`, or `/` for the buckets) are signed for: what the server
    /// said, not what the session says, once that is known.
    pub fn region(&self, dir: &str) -> Option<&str> {
        let Place::S3 {
            endpoint, bucket, ..
        } = &self.target.place
        else {
            return None;
        };
        let open = dir.trim_start_matches('/').split('/').next().unwrap_or("");
        let own = (bucket.as_ref()).or(self.bucket.as_ref().map(|(b, _)| b));
        if let Some(told) = self.regions.get(open) {
            return Some(told);
        }
        // The one of the sign-in is about the session's bucket, or about the list when it names none.
        let of_sign_in = own.map_or(open.is_empty(), |b| b.as_str() == open);
        (self.signed.as_ref().and_then(|s| s.region.as_deref()))
            .filter(|_| of_sign_in)
            .or(Some(endpoint.region().as_str()))
    }

    /// The engine found `bucket` in another region.
    pub fn region_told(&mut self, bucket: String, region: String) {
        if self.regions.len() < MAX_REGIONS || self.regions.contains_key(&bucket) {
            self.regions.insert(bucket, region);
        }
    }

    /// S3: what unfinished uploads left on this server.
    pub fn leftovers(&self) -> &Leftovers {
        &self.leftovers
    }

    pub fn leftovers_mut(&mut self) -> &mut Leftovers {
        &mut self.leftovers
    }

    /// The connection worked until something ended it that nobody asked for.
    pub fn ended_by_itself(&self) -> bool {
        self.worked && self.signed.is_none()
    }

    /// Whether it is known who signs in, so that only the secret has to be typed.
    pub fn knows_user(&self) -> bool {
        self.user().is_some()
    }

    /// The saved credential the next step uses, unless something is typed.
    fn credential(&self) -> Option<&str> {
        (self.target.credential.as_deref()).filter(|_| self.credential_off.is_none())
    }

    /// Who signs in, or did: the name every question and the strip show. A saved credential's own name wins over the
    /// session's, as it does in the engine; while it isn't known, nobody is named rather than somebody else.
    fn user(&self) -> Option<String> {
        if let Some(s) = &self.signed {
            return Some(s.user.clone());
        }
        if let Some(t) = &self.typed {
            return Some(t.user.clone());
        }
        match self.credential().map(|id| self.vault.login_name(id)) {
            Some(LoginName::Own(name)) => Some(name),
            Some(LoginName::Unread) => None,
            Some(LoginName::Sessions) | None => self.target.user.clone(),
        }
    }

    /// The saved credential that `step` asks about or signs in with, if its name has to be read before it can be shown
    /// ([`LoginName::Unread`]). Not earlier: without encryption nothing is opened before the user agreed to that.
    pub fn unread_for(&self, step: &Step) -> Option<&str> {
        let saved = match step {
            Step::Ask(Ask::Confirm { .. }) => true,
            Step::Start(l) => l.saved(),
            Step::Ask(_) | Step::Failed(_) => false,
        };
        (self.credential().filter(|_| saved))
            .filter(|id| self.vault.login_name(id) == LoginName::Unread)
    }

    pub fn asked(&self) -> Option<&Ask> {
        self.asked.as_ref()
    }

    /// The identity strip's text ([`Target::label`]), with the name typed on the card and the bucket typed there.
    pub fn label(&self) -> String {
        let mut t = self.target.clone();
        if let (Place::S3 { bucket, .. }, Some((b, _))) = (&mut t.place, &self.bucket)
            && bucket.is_none()
        {
            *bucket = Some(b.clone());
        }
        t.label_of(self.user().as_deref())
    }

    pub fn set_vault(&mut self, vault: Arc<dyn FtpVault>) {
        self.vault = vault;
    }

    /// A typed secret or a yes to a saved one is held for a sign-in.
    pub fn holds_login(&self) -> bool {
        self.typed.is_some() || self.confirmed.is_some()
    }

    fn ask(&mut self, a: Ask) -> Step {
        self.asked = Some(a.clone());
        Step::Ask(a)
    }

    /// The attempt is over: nothing typed or agreed to outlives it.
    pub fn attempt_over(&mut self) {
        self.asked = None;
        self.typed = None;
        self.confirmed = None;
        self.plain_ok = None;
        self.signed = None;
        self.regions.clear();
        self.leftovers.connection_over();
        self.bucket = self.bucket.take().filter(|(_, taken)| *taken);
    }

    /// The user asked to connect: from the first step, with nothing carried over from an earlier attempt but a refused
    /// credential.
    pub fn begin(&mut self, prod: bool) -> Step {
        self.attempt_over();
        self.worked = false;
        if let Some(next) = self.next.take() {
            self.take_target(next);
        }
        self.step(prod)
    }

    fn take_target(&mut self, t: Target) {
        if t.credential != self.target.credential {
            self.credential_off = None;
        }
        if t.place != self.target.place {
            self.bucket = None;
        }
        self.target = t;
    }

    /// Stops an attempt, or puts a question away.
    pub fn cancel(&mut self, note: Option<Note>) -> Step {
        self.attempt_over();
        self.ask(Ask::Connect { note })
    }

    /// The next step, from what is known now.
    fn step(&mut self, prod: bool) -> Step {
        self.asked = None;
        if self.target.plain() && !self.plain_agreed(prod) {
            return self.ask(Ask::Plain);
        }
        let anonymous = self.target.anonymous();
        let mut token = None;
        let (user, password) = if anonymous {
            (String::new(), None)
        } else if let Some(t) = &self.typed {
            token = t.token.as_ref().map(copy);
            let offered = self.target.remember_offer(prod).is_offered();
            let remember = match &self.target.session {
                // The engine refuses to keep a temporary key and says so.
                Some(id) if t.remember && offered => Some(Remember {
                    session: id.clone(),
                    allow_unencrypted: t.allow_unencrypted,
                }),
                _ => None,
            };
            let password = copy(&t.secret);
            (
                t.user.clone(),
                Some(FtpPassword::Typed { password, remember }),
            )
        } else if let (Some(id), None) = (&self.target.credential, &self.credential_off) {
            let credential = id.clone();
            let confirmed = self.confirmed.as_deref() == Some(id);
            // The index can't be read: the engine asks the same again before the release, and says why.
            if !confirmed && let Ok(Some(ask)) = self.vault.asks_first(id) {
                return self.ask(Ask::Confirm {
                    label: ask.label,
                    imported: !ask.every_time,
                });
            }
            // Only where the credential has no name of its own.
            let user = self.target.user.clone().unwrap_or_default();
            let stored = FtpPassword::Stored {
                credential,
                confirmed,
            };
            (user, Some(stored))
        } else {
            let why = self.credential_off.clone();
            return self.ask(Ask::Secret { why });
        };
        let pin = match self.pin() {
            Ok(pin) => pin,
            Err(note) => return self.cancel(Some(note)),
        };
        self.pinned = pin.is_some();
        self.by_typed = matches!(password, Some(FtpPassword::Typed { .. }));
        let vault = self.vault.clone();
        Step::Start(match &self.target.place {
            Place::Ftp {
                host, port, mode, ..
            } => {
                let security = match mode {
                    FtpMode::ExplicitTls => myxterm_ftp::Security::ExplicitTls,
                    FtpMode::Plain => myxterm_ftp::Security::Unencrypted,
                };
                let mut config = myxterm_ftp::Config::new(host.clone(), security);
                config.port = *port;
                config.pinned_cert = pin;
                Login::Ftp(Box::new(FtpLogin {
                    config,
                    user,
                    who: password.map_or(FtpWho::Anonymous, FtpWho::Password),
                    prod,
                    vault,
                }))
            }
            Place::S3 {
                endpoint,
                bucket,
                folder,
            } => {
                let Some(password) = password else {
                    return self.ask(Ask::Secret { why: None });
                };
                let mut config = myxterm_s3::Config::new(endpoint.clone());
                config.pinned_cert = pin;
                let typed = self.bucket.as_ref().map(|(b, _)| b.clone());
                // Asked again here, not taken from having come this far: the engine's own check must mean something.
                let plain_http_confirmed = self.target.plain() && self.plain_agreed(prod);
                Login::S3(Box::new(S3Login {
                    config,
                    user,
                    password,
                    token,
                    bucket: bucket.clone().or(typed),
                    folder: folder.clone(),
                    prod,
                    plain_http_confirmed,
                    vault,
                }))
            }
        })
    }

    /// On PROD it is asked before every connection; an answer given before the session became PROD is none.
    fn plain_agreed(&self, prod: bool) -> bool {
        if let Some(as_prod) = self.plain_ok {
            return as_prod || !prod;
        }
        !prod
            && (self.target.plain_key().zip(self.records.consent.as_ref()))
                .is_some_and(|(k, p)| Consent::has(p, &k))
    }

    /// The pinned certificate. "Can't tell" is never "no pin".
    fn pin(&self) -> Result<Option<CertPin>, Note> {
        let Some(path) = self.records.pins.as_ref().filter(|_| self.target.can_pin()) else {
            return Ok(None);
        };
        let store = PinStore::open(path).map_err(|e| Note::PinsUnreadable {
            error: e.to_string(),
        })?;
        let (host, port) = self.target.host_port();
        match store.lookup(self.target.pin_scope(), &host, port) {
            Lookup::Pinned(p) => Ok(Some(p)),
            Lookup::Unpinned => Ok(None),
            Lookup::Damaged { line } => Err(Note::PinsDamaged { line }),
        }
    }

    // ---- Answers. `None`: that question isn't open, so nothing happens. ----

    /// "Continue without encryption".
    pub fn agree_plain(&mut self, prod: bool) -> Option<Step> {
        if self.asked != Some(Ask::Plain) {
            return None;
        }
        self.worked = false;
        self.plain_ok = Some(prod);
        if !prod && let (Some(k), Some(p)) = (self.target.plain_key(), &self.records.consent) {
            Consent::agree(p, k);
        }
        Some(self.step(prod))
    }

    /// "Use it": this credential, this attempt.
    pub fn confirm(&mut self, prod: bool) -> Option<Step> {
        if !matches!(self.asked, Some(Ask::Confirm { .. })) {
            return None;
        }
        self.worked = false;
        self.confirmed = self.target.credential.clone();
        Some(self.step(prod))
    }

    /// The sign-in card was filled in.
    pub fn typed(&mut self, typed: Typed, prod: bool) -> Option<Step> {
        if !matches!(self.asked, Some(Ask::Secret { .. })) {
            return None;
        }
        self.worked = false;
        self.typed = Some(typed);
        Some(self.step(prod))
    }

    /// The bucket card was filled in. `key`: the secret was typed again there, because it may be what is wrong; it takes
    /// the place of the one before, with that one's token and "Remember".
    pub fn bucket(&mut self, name: BucketName, key: Option<Retyped>, prod: bool) -> Option<Step> {
        if !matches!(self.asked, Some(Ask::Bucket { .. })) {
            return None;
        }
        if let Some(Retyped { user, secret }) = key {
            let user = self.user().or(user)?;
            let before = self.typed.take();
            self.confirmed = None;
            self.typed = Some(match before {
                Some(t) => Typed { secret, ..t },
                None => Typed {
                    user,
                    secret,
                    token: None,
                    remember: false,
                    allow_unencrypted: false,
                },
            });
        }
        self.worked = false;
        self.bucket = Some((name, false));
        Some(self.step(prod))
    }

    /// Whether the open question is a changed certificate that may be replaced: that of the session's own server, where
    /// the user decides about certificates (S3 can be sent on to another host, which has no pin of its own), met by a new
    /// connection. One that took another's place in the middle of a connection is seen anew first, as in [`Self::trust`].
    pub fn can_replace(&self) -> bool {
        let own = self.target.host_port();
        matches!(&self.asked, Some(Ask::Changed { host, port, before: false, .. })
            if self.target.can_pin() && host.eq_ignore_ascii_case(&own.0) && *port == own.1)
    }

    /// "Trust": pins the certificate the user read, and goes on. An existing pin is never replaced from here, nor is a
    /// certificate trusted that took another's place in the middle of a connection, or one of another host than the
    /// session's.
    pub fn trust(&mut self, sha256: [u8; 32], prod: bool) -> Option<Step> {
        let (host, port) = self.target.host_port();
        let open = match &self.asked {
            Some(Ask::Certificate {
                host: of,
                info,
                before: false,
            }) => info.sha256 == sha256 && of.eq_ignore_ascii_case(&host),
            _ => false,
        };
        if !open || !self.target.can_pin() {
            return None;
        }
        let saved = match &self.records.pins {
            Some(p) => PinStore::open(p)
                .and_then(|mut s| {
                    s.insert_new(self.target.pin_scope(), &host, port, CertPin(sha256))
                })
                .map_err(|e| Some(e.to_string())),
            None => Err(None),
        };
        Some(match saved {
            Ok(true) => self.step(prod),
            Ok(false) => self.cancel(Some(Note::AlreadyPinned)),
            Err(error) => self.cancel(Some(Note::PinNotSaved { error })),
        })
    }

    // ---- What happens meanwhile ----

    /// The saved session was edited. Where and how it connects changes at once when nothing is connected, else from
    /// the next connection on. A question that is open named the old target: it is put away.
    pub fn retarget(&mut self, target: Target) -> Option<Step> {
        if self.next.as_ref().unwrap_or(&self.target) == &target {
            return None;
        }
        if self.asked.is_none() {
            self.next = Some(target);
            return None;
        }
        self.next = None;
        self.credential_off = None;
        self.take_target(target);
        Some(self.cancel(Some(Note::SessionChanged)))
    }

    /// The server took the login. Returns the new credential, when one was stored, and what it is for.
    pub fn signed_in(&mut self, s: SignedIn) -> Option<Kept> {
        self.asked = None;
        self.typed = None; // wiped: the engine keeps what it needs
        self.confirmed = None;
        if let Some((_, taken)) = &mut self.bucket {
            *taken = true;
        }
        let new = match (&s.remembered, &self.target.session) {
            (Some(Ok((id, label))), Some(session)) => Some(if self.still_for(&s.user) {
                self.target.credential = Some(id.clone());
                if let Some(next) = &mut self.next {
                    next.credential = Some(id.clone());
                }
                self.credential_off = None;
                // It is the saved one from now on, also when the server refuses it later.
                self.by_typed = false;
                Kept::Assign {
                    session: session.clone(),
                    credential: id.clone(),
                    label: label.clone(),
                }
            } else {
                Kept::Unassigned {
                    label: label.clone(),
                }
            }),
            _ => None,
        };
        self.worked = true;
        self.signed = Some(s);
        new
    }

    /// The session doesn't name the login `new` after all ([`Kept::Assign`] couldn't be written): it names `real`. The
    /// next connect asks for what the session names, and nothing else would be given out.
    pub fn not_assigned(&mut self, new: &str, real: Option<String>) {
        for t in std::iter::once(&mut self.target).chain(&mut self.next) {
            if t.credential.as_deref() == Some(new) {
                t.credential.clone_from(&real);
            }
        }
    }

    /// Whether the session, edited while the sign-in ran, still means the login `user` that just worked.
    fn still_for(&self, user: &str) -> bool {
        let Some(next) = &self.next else { return true };
        next.is_s3() == self.target.is_s3()
            && next.host_port() == self.target.host_port()
            && next.user.as_deref().is_none_or(|u| u == user)
            && next.credential == self.target.credential
    }

    /// The sign-in failed, or the connection is over for good.
    pub fn stopped(&mut self, stop: Stop) -> Step {
        self.signed = None;
        // The session was edited meanwhile. Whatever would be asked now is about the old server, and the answer would go
        // there. (What only ended is told as it is; the next connect takes the edited session.)
        let asks = !matches!(
            stop,
            Stop::Ftp(FtpStop::Failed { .. }) | Stop::S3(S3Stop::Failed { .. })
        );
        if asks && let Some(next) = self.next.take() {
            self.credential_off = None;
            self.take_target(next);
            return self.cancel(Some(Note::SessionChanged));
        }
        let before = self.worked;
        let (ftp_host, ftp_port) = self.target.host_port();
        // The certificate and the bucket question are the two stops that the typed secret (or the yes to the saved one)
        // waits for.
        match stop {
            Stop::Ftp(FtpStop::Untrusted(info)) => self.ask(Ask::Certificate {
                host: ftp_host,
                info,
                before,
            }),
            Stop::S3(S3Stop::Untrusted { host, info }) => {
                self.ask(Ask::Certificate { host, info, before })
            }
            // The engine asks for what `plain_agreed` should have settled: the card again, with what was typed.
            Stop::S3(S3Stop::PlainHttp) => self.ask(Ask::Plain),
            Stop::S3(S3Stop::BucketNeeded { .. }) => self.ask(Ask::Bucket { why: None }),
            // Most likely the name that was just typed: no need to type the secret again for another one.
            Stop::S3(S3Stop::Failed { reason })
                if self.next.is_none()
                    && self.holds_login()
                    && matches!(self.bucket, Some((_, false))) =>
            {
                self.ask(Ask::Bucket { why: Some(reason) })
            }
            Stop::Ftp(FtpStop::CertificateChanged { pinned, presented }) => {
                self.changed((ftp_host, ftp_port), pinned, presented)
            }
            Stop::S3(S3Stop::CertificateChanged {
                host,
                port,
                pinned,
                presented,
            }) => self.changed((host, port), pinned, presented),
            Stop::Ftp(FtpStop::Refused { reason, stored })
            | Stop::S3(S3Stop::Refused { reason, stored }) => {
                self.forget_login();
                let saved = stored.is_some() || !self.by_typed && self.credential().is_some();
                let why = Why::Refused { reason, saved };
                if saved {
                    self.credential_off = Some(why.clone());
                }
                self.ask(Ask::Secret { why: Some(why) })
            }
            Stop::Ftp(FtpStop::Vault { reason }) | Stop::S3(S3Stop::Vault { reason }) => {
                self.forget_login();
                self.credential_off = Some(Why::Vault { reason });
                let why = self.credential_off.clone();
                self.ask(Ask::Secret { why })
            }
            Stop::Ftp(FtpStop::Failed { reason }) | Stop::S3(S3Stop::Failed { reason }) => {
                self.attempt_over();
                Step::Failed(reason)
            }
        }
    }

    fn changed(
        &mut self,
        (host, port): (String, u16),
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    ) -> Step {
        self.forget_login();
        self.ask(Ask::Changed {
            host,
            port,
            pinned,
            presented,
            before: self.worked,
        })
    }

    fn forget_login(&mut self) {
        self.typed = None;
        self.confirmed = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use myxterm_files::ftp_signin::AskFirst;
    use myxterm_sessions::s3::{S3Addressing, S3Security, S3Service};
    use myxterm_sessions::{Entry, Kind};
    use myxterm_vault::remember::Held;
    use myxterm_vault::{Destination, Error, Release};

    const PIN: [u8; 32] = [7; 32];

    /// Holds one credential that asks before each use.
    struct Asks;

    impl FtpVault for Asks {
        fn asks_first(&self, id: &str) -> Result<Option<AskFirst>, Error> {
            Ok((id == "careful").then(|| AskFirst {
                label: "Careful".into(),
                every_time: true,
            }))
        }
        fn login_name(&self, id: &str) -> LoginName {
            match id {
                "admin" => LoginName::Own("the-admin".into()),
                "unread" => LoginName::Unread,
                _ => LoginName::Sessions,
            }
        }
        fn release_to(&self, id: &str, _: &Destination<'_>) -> Result<Release, Error> {
            Err(Error::NotFound(id.into()))
        }
        fn mark_rejected(&self, _: &str) {}
        fn accepted(&self, _: &str) {}
        fn remember(&self, _: Held) -> Result<(String, String), Error> {
            Err(Error::NotFound(String::new()))
        }
    }

    /// Every test runs for both protocols.
    fn entries() -> [Entry; 2] {
        let e = Entry {
            id: "id".into(),
            host: "files.example".into(),
            user: Some("AKIAIOSFODNN7EXAMPLE".into()),
            kind: Kind::Ftp,
            ..Entry::default()
        };
        let mut s3 = Entry {
            kind: Kind::S3,
            ..e.clone()
        };
        s3.s3.service = S3Service::Custom;
        s3.s3.region = "us-east-1".into();
        [e, s3]
    }

    fn plain(mut e: Entry) -> Entry {
        e.ftp.mode = FtpMode::Plain;
        if e.kind == Kind::S3 {
            e.s3.security = S3Security::Plain;
        }
        e
    }

    fn signin(e: &Entry, dir: &std::path::Path) -> SignIn {
        let records = Records {
            pins: Some(dir.join("pins.txt")),
            consent: Some(dir.join("consent.toml")),
        };
        SignIn::new(Target::of(e).unwrap(), Arc::new(Asks), records)
    }

    fn typed() -> Typed {
        Typed {
            user: "AKIAIOSFODNN7EXAMPLE".into(),
            secret: Secret::from_slice(b"made-up"),
            token: None,
            remember: false,
            allow_unencrypted: false,
        }
    }

    fn info() -> Box<CertInfo> {
        Box::new(CertInfo {
            subject: String::new(),
            issuer: String::new(),
            sans: Vec::new(),
            not_before: None,
            not_after: None,
            sha256: PIN,
            error: String::new(),
        })
    }

    fn untrusted(e: &Entry) -> Stop {
        let info = info();
        match e.kind {
            Kind::S3 => Stop::S3(S3Stop::Untrusted {
                host: "files.example".into(),
                info,
            }),
            _ => Stop::Ftp(FtpStop::Untrusted(info)),
        }
    }

    fn changed(e: &Entry) -> Stop {
        let (pinned, presented) = ([1; 32], info());
        match e.kind {
            Kind::S3 => Stop::S3(S3Stop::CertificateChanged {
                host: "files.example".into(),
                port: 443,
                pinned,
                presented,
            }),
            _ => Stop::Ftp(FtpStop::CertificateChanged { pinned, presented }),
        }
    }

    fn pinned(s: &Step) -> Option<CertPin> {
        match s {
            Step::Start(Login::Ftp(l)) => l.config.pinned_cert,
            Step::Start(Login::S3(l)) => l.config.pinned_cert,
            _ => panic!("nothing starts"),
        }
    }

    fn starts(s: &Step) -> bool {
        matches!(s, Step::Start(_))
    }

    #[test]
    fn without_encryption_is_agreed_to_once_and_on_prod_every_time() {
        for e in entries().map(plain) {
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            assert!(matches!(s.begin(false), Step::Ask(Ask::Plain)));
            assert!(matches!(
                s.agree_plain(false),
                Some(Step::Ask(Ask::Secret { why: None }))
            ));
            // Another tab, another start of the app: agreed already, except as PROD.
            let mut s = signin(&e, dir.path());
            assert!(matches!(s.begin(false), Step::Ask(Ask::Secret { .. })));
            assert!(matches!(s.begin(true), Step::Ask(Ask::Plain)));
            assert!(matches!(
                s.agree_plain(true),
                Some(Step::Ask(Ask::Secret { .. }))
            ));
            assert!(matches!(s.begin(true), Step::Ask(Ask::Plain)));
        }
    }

    #[test]
    fn a_yes_from_before_prod_is_no_yes_for_prod() {
        for e in entries().map(plain) {
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            s.begin(false);
            s.agree_plain(false);
            assert!(matches!(
                s.typed(typed(), true),
                Some(Step::Ask(Ask::Plain))
            ));
        }
    }

    #[test]
    fn a_pin_is_used_and_never_replaced() {
        for e in entries() {
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            s.begin(false);
            let step = s.typed(typed(), false).unwrap();
            assert_eq!(pinned(&step), None);
            // The question holds the typed secret; only the certificate on the card can be trusted.
            assert!(matches!(
                s.stopped(untrusted(&e)),
                Step::Ask(Ask::Certificate { .. })
            ));
            assert!(s.holds_login());
            assert!(s.trust([9; 32], false).is_none());
            assert_eq!(pinned(&s.trust(PIN, false).unwrap()), Some(CertPin(PIN)));

            let mut s = signin(&e, dir.path());
            s.begin(false);
            assert_eq!(
                pinned(&s.typed(typed(), false).unwrap()),
                Some(CertPin(PIN))
            );
            // Another one is a stop: nothing held, no way to trust it.
            assert!(matches!(
                s.stopped(changed(&e)),
                Step::Ask(Ask::Changed { .. })
            ));
            assert!(!s.holds_login());
            assert!(s.trust(PIN, false).is_none());
            // Not even when the engine were to ask as for an unknown one.
            s.begin(false);
            s.typed(typed(), false);
            s.stopped(untrusted(&e));
            assert!(matches!(
                s.trust(PIN, false),
                Some(Step::Ask(Ask::Connect {
                    note: Some(Note::AlreadyPinned)
                }))
            ));
        }
    }

    #[test]
    fn a_pin_file_that_cant_be_read_stops_the_sign_in() {
        for e in entries() {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("pins.txt"), "what is this\n").unwrap();
            let mut s = signin(&e, dir.path());
            s.begin(false);
            assert!(matches!(
                s.typed(typed(), false),
                Some(Step::Ask(Ask::Connect {
                    note: Some(Note::PinsDamaged { line: 1 })
                }))
            ));
            assert!(!s.holds_login());

            // Not readable at all: that is no "nothing pinned" either.
            std::fs::remove_file(dir.path().join("pins.txt")).unwrap();
            std::fs::create_dir(dir.path().join("pins.txt")).unwrap();
            s.begin(false);
            assert!(matches!(
                s.typed(typed(), false),
                Some(Step::Ask(Ask::Connect {
                    note: Some(Note::PinsUnreadable { .. })
                }))
            ));
        }
    }

    #[test]
    fn a_careful_credential_is_agreed_to_at_every_connection() {
        for mut e in entries() {
            e.credential = Some("careful".into());
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            assert!(matches!(s.begin(false), Step::Ask(Ask::Confirm { .. })));
            assert!(starts(&s.confirm(false).unwrap()));
            assert!(s.confirm(false).is_none(), "one answer per question");
            assert!(matches!(s.begin(false), Step::Ask(Ask::Confirm { .. })));
        }
    }

    #[test]
    fn a_refused_saved_secret_is_not_used_again() {
        for mut e in entries() {
            e.credential = Some("other".into());
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            assert!(starts(&s.begin(false)));
            let (reason, stored) = ("no".to_string(), Some("other".to_string()));
            let stop = match e.kind {
                Kind::S3 => Stop::S3(S3Stop::Refused { reason, stored }),
                _ => Stop::Ftp(FtpStop::Refused { reason, stored }),
            };
            assert!(matches!(
                s.stopped(stop),
                Step::Ask(Ask::Secret {
                    why: Some(Why::Refused { saved: true, .. })
                })
            ));
            assert!(matches!(
                s.begin(false),
                Step::Ask(Ask::Secret { why: Some(_) })
            ));
        }
    }

    #[test]
    fn nothing_typed_outlives_its_attempt() {
        for e in entries() {
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            for end in 0..3 {
                s.begin(false);
                s.typed(typed(), false);
                assert!(s.holds_login());
                match end {
                    0 => drop(s.cancel(None)),
                    1 => s.attempt_over(),
                    _ => {
                        let reason = "gone".to_string();
                        assert!(matches!(
                            s.stopped(match e.kind {
                                Kind::S3 => Stop::S3(S3Stop::Failed { reason }),
                                _ => Stop::Ftp(FtpStop::Failed { reason }),
                            }),
                            Step::Failed(_)
                        ));
                    }
                }
                assert!(!s.holds_login(), "{end}");
            }
        }
    }

    /// BUG-314: what decides that the open connection is still where the edited session leads.
    #[test]
    fn a_connection_is_at_the_session_that_leads_there() {
        fn at(s: &SignIn, e: &Entry, edit: impl Fn(&mut Entry)) -> bool {
            let mut e = e.clone();
            edit(&mut e);
            s.is_at(&Target::of(&e).unwrap())
        }
        let dir = tempfile::tempdir().unwrap();
        for mut e in entries() {
            e.user = Some("me".into());
            e.s3.bucket = Some("bucket".into());
            let s = signin(&e, dir.path());
            assert!(at(&s, &e, |_| ()));
            assert!(at(&s, &e, |e| e.name = "another".into()));
            assert!(at(&s, &e, |e| e.host = "Files.Example".into()));
            assert!(at(&s, &e, |e| {
                e.ftp.folder = Some("/pub".into());
                e.s3.folder = Some("pub".into());
            }));
            // A session that names nobody means whoever signed in.
            assert!(at(&s, &e, |e| e.user = None));
            assert!(at(&s, &e, |e| e.credential = Some("no-name".into())));
            assert!(!at(&s, &e, |e| e.credential = Some("admin".into())));
            assert!(!at(&s, &e, |e| e.credential = Some("unread".into())));
            assert!(!at(&s, &e, |e| e.user = Some("Me".into())));
            assert!(!at(&s, &e, |e| e.host = "other.example".into()));
            assert!(!at(&s, &e, |e| e.port = Some(4000)));
            if e.kind == Kind::Ftp {
                assert!(at(&s, &e, |e| e.port = Some(21)));
                assert!(!at(&s, &e, |e| e.ftp.mode = FtpMode::Plain));
                assert!(!at(&s, &e, |e| e.ftp.anonymous = true));
            } else {
                let other = |e: &mut Entry| e.s3.bucket = Some("other-bucket".into());
                assert!(!at(&s, &e, |e| e.s3.region = "eu-west-1".into()));
                assert!(!at(&s, &e, other));
                assert!(!at(&s, &e, |e| e.s3.addressing = S3Addressing::VirtualHost));
                assert!(!at(&s, &e, |e| e.s3.security = S3Security::Plain));
            }
            // A saved login's own name wins; another secret of the same login is the same place.
            e.credential = Some("admin".into());
            let s = signin(&e, dir.path());
            assert!(at(&s, &e, |e| {
                e.credential = None;
                e.user = Some("the-admin".into());
            }));
            assert!(!at(&s, &e, |e| {
                e.credential = None;
                e.user = Some("me".into());
            }));
        }
        let [ftp, s3] = entries().map(|e| (signin(&e, dir.path()), Target::of(&e).unwrap()));
        assert!(!ftp.0.is_at(&s3.1) && !s3.0.is_at(&ftp.1));
    }

    #[test]
    fn an_edited_session_puts_the_question_away() {
        for e in entries() {
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            s.begin(false);
            let mut other = e.clone();
            other.host = "other.example".into();
            let other = Target::of(&other).unwrap();
            assert!(matches!(
                s.retarget(other.clone()),
                Some(Step::Ask(Ask::Connect {
                    note: Some(Note::SessionChanged)
                }))
            ));
            assert_eq!(s.target(), &other);
            // While it connects, the running attempt goes on with what it was started for.
            s.begin(false);
            s.typed(typed(), false);
            assert!(s.retarget(Target::of(&e).unwrap()).is_none());
            assert_eq!(s.target(), &other);
            s.begin(false);
            assert_eq!(s.target(), &Target::of(&e).unwrap());
        }
    }

    /// Review GHSA-46cm R4, S2: the question about the old server stayed, and what was typed went there.
    #[test]
    fn an_edit_during_the_sign_in_asks_nothing_more_about_the_old_server() {
        for e in entries() {
            for refused in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut s = signin(&e, dir.path());
                s.begin(false);
                s.typed(typed(), false);
                let mut other = e.clone();
                other.host = "other.example".into();
                let other = Target::of(&other).unwrap();
                assert!(s.retarget(other.clone()).is_none(), "it still connects");
                let reason = "the session changed meanwhile".to_string();
                let stop = match (e.kind, refused) {
                    (Kind::S3, false) => Stop::S3(S3Stop::Vault { reason }),
                    (Kind::S3, true) => Stop::S3(S3Stop::Refused {
                        reason,
                        stored: None,
                    }),
                    (_, false) => Stop::Ftp(FtpStop::Vault { reason }),
                    (_, true) => Stop::Ftp(FtpStop::Refused {
                        reason,
                        stored: None,
                    }),
                };
                assert!(matches!(
                    s.stopped(stop),
                    Step::Ask(Ask::Connect {
                        note: Some(Note::SessionChanged)
                    })
                ));
                assert_eq!(s.target(), &other);
                assert!(!s.holds_login(), "typed for the old one");
            }
        }
    }

    fn caps() -> Caps {
        Caps {
            exclusive_create: false,
            verify_by_handle: false,
            noclobber_commit: myxterm_files::NoclobberCommit::None,
            atomic_replace: true,
            hash: myxterm_files::HashCap::None,
            exact_mtime: true,
            set_mtime: false,
            set_mode: false,
            lstat: true,
            concurrent_ops: true,
            utf8_names: true,
            in_place_new: false,
            staged_upload: true,
            implicit_folders: true,
            read_from: true,
        }
    }

    fn bucket_of(s: &Step) -> Option<String> {
        match s {
            Step::Start(Login::S3(l)) => l.bucket.as_ref().map(|b| b.as_str().to_string()),
            _ => panic!("nothing starts"),
        }
    }

    #[test]
    fn a_key_that_may_not_list_is_asked_for_its_bucket() {
        let [_, e] = entries();
        let dir = tempfile::tempdir().unwrap();
        let mut s = signin(&e, dir.path());
        let name = |n: &str| BucketName::new(n).unwrap();
        assert!(
            s.bucket(name("early"), None, false).is_none(),
            "not asked yet"
        );
        s.begin(false);
        s.typed(typed(), false);
        let needed = || {
            Stop::S3(S3Stop::BucketNeeded {
                reason: String::new(),
            })
        };
        assert!(matches!(
            s.stopped(needed()),
            Step::Ask(Ask::Bucket { why: None })
        ));
        assert!(s.holds_login(), "the key works: it isn't typed twice");
        assert_eq!(
            bucket_of(&s.bucket(name("wrong"), None, false).unwrap()).as_deref(),
            Some("wrong")
        );
        let failed = || {
            Stop::S3(S3Stop::Failed {
                reason: "no such bucket".into(),
            })
        };
        assert!(matches!(
            s.stopped(failed()),
            Step::Ask(Ask::Bucket { why: Some(_) })
        ));
        s.bucket(name("right"), None, false).unwrap();
        assert!(s.label().ends_with("/right"), "{}", s.label());
        s.signed_in(SignedIn {
            caps: caps(),
            user: "u".into(),
            unencrypted_credential: false,
            remembered: None,
            region: None,
        });
        // It worked, so the next connection uses it; one that never worked is asked for again.
        s.begin(false);
        assert_eq!(
            bucket_of(&s.typed(typed(), false).unwrap()).as_deref(),
            Some("right")
        );
        assert!(matches!(s.stopped(failed()), Step::Failed(_)));
    }

    fn started(s: Step) -> S3Login {
        match s {
            Step::Start(Login::S3(l)) => *l,
            _ => panic!("nothing starts"),
        }
    }

    /// The secret may be what is wrong: typed again on the bucket card it takes the place of the one before, whether
    /// that was typed or saved, and nothing else changes.
    #[test]
    fn the_key_can_be_typed_again_with_the_bucket() {
        let [_, e] = entries();
        let dir = tempfile::tempdir().unwrap();
        let name = || BucketName::new("right").unwrap();
        let needed = || {
            Stop::S3(S3Stop::BucketNeeded {
                reason: String::new(),
            })
        };
        let again = |user: Option<&str>| {
            Some(Retyped {
                user: user.map(str::to_string),
                secret: Secret::from_slice(b"second"),
            })
        };
        let secret = |l: &S3Login| match &l.password {
            FtpPassword::Typed { password, .. } => password.expose().to_vec(),
            FtpPassword::Stored { .. } => panic!("the saved one"),
        };
        let mut s = signin(&e, dir.path());
        s.begin(false);
        let mut t = typed();
        t.token = Some(Secret::from_slice(b"token"));
        s.typed(t, false);
        s.stopped(needed());
        let l = started(s.bucket(name(), again(None), false).unwrap());
        assert_eq!(secret(&l), b"second");
        assert!(l.token.is_some() && l.user == "AKIAIOSFODNN7EXAMPLE");

        // Instead of a saved one; without a name to go with it, it is no answer.
        let mut e = e;
        e.credential = Some("other".into());
        e.user = None;
        let mut s = signin(&e, dir.path());
        assert!(starts(&s.begin(false)));
        s.stopped(needed());
        assert!(!s.knows_user());
        assert!(s.bucket(name(), again(None), false).is_none());
        let l = started(s.bucket(name(), again(Some("me")), false).unwrap());
        assert_eq!(
            (secret(&l).as_slice(), l.user.as_str()),
            (&b"second"[..], "me")
        );
        assert!(l.token.is_none());
    }

    /// The engine is told that http was agreed to only when it was, and its own refusal is the question again.
    #[test]
    fn the_engine_hears_of_the_agreement() {
        let [_, tls] = entries();
        let dir = tempfile::tempdir().unwrap();
        let mut s = signin(&tls, dir.path());
        s.begin(false);
        assert!(!started(s.typed(typed(), false).unwrap()).plain_http_confirmed);

        let mut s = signin(&plain(tls), dir.path());
        s.begin(true);
        s.agree_plain(true);
        assert!(started(s.typed(typed(), true).unwrap()).plain_http_confirmed);
        assert!(matches!(
            s.stopped(Stop::S3(S3Stop::PlainHttp)),
            Step::Ask(Ask::Plain)
        ));
        assert!(s.typed(typed(), true).is_none(), "nothing starts meanwhile");
        let l = started(s.agree_plain(true).unwrap());
        assert!(l.plain_http_confirmed);
    }

    /// The strip's region is the one of the folder that is open, never the session's word for another bucket's.
    #[test]
    fn the_region_is_the_open_buckets() {
        let [ftp, mut e] = entries();
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(signin(&ftp, dir.path()).region("/a"), None);
        e.s3.bucket = Some("own".into());
        let mut s = signin(&e, dir.path());
        assert_eq!(
            s.region("/own/x"),
            Some("us-east-1"),
            "what the session says"
        );
        s.signed_in(SignedIn {
            caps: caps(),
            user: "u".into(),
            unencrypted_credential: false,
            remembered: None,
            region: Some("eu-west-3".into()),
        });
        s.region_told("far".into(), "ap-south-1".into());
        for (dir, region) in [
            ("/own", "eu-west-3"),
            ("/own/a/b", "eu-west-3"),
            ("/far/x", "ap-south-1"),
            ("/owner", "us-east-1"),
            ("/", "us-east-1"),
        ] {
            assert_eq!(s.region(dir), Some(region), "{dir}");
        }
        s.begin(false);
        assert_eq!(s.region("/far"), Some("us-east-1"), "asked anew");
    }

    /// They stay when the session goes elsewhere: they are still on their server, and nothing else knows of them.
    #[test]
    fn leftovers_outlive_the_target() {
        use myxterm_files::{UnfinishedUpload, UploadState};
        let [_, mut e] = entries();
        let dir = tempfile::tempdir().unwrap();
        let mut s = signin(&e, dir.path());
        let upload = UnfinishedUpload {
            path: "/bucket/a".into(),
            upload_id: "1".into(),
        };
        let server = s.target().address();
        (s.leftovers_mut()).told(upload, UploadState::Kept, &server, true);
        s.begin(false);
        e.host = "elsewhere.example".into();
        s.retarget(Target::of(&e).unwrap());
        assert_ne!(s.target().address(), server);
        assert_eq!(s.leftovers().all().len(), 1);
        assert!(!s.leftovers().all()[0].by_itself);
    }

    fn worked(
        s: &mut SignIn,
        remembered: Option<Result<(String, String), String>>,
    ) -> Option<Kept> {
        s.signed_in(SignedIn {
            caps: caps(),
            user: "AKIAIOSFODNN7EXAMPLE".into(),
            unencrypted_credential: false,
            remembered,
            region: None,
        })
    }

    fn refused(e: &Entry, stored: Option<&str>) -> Stop {
        let (reason, stored) = ("no".to_string(), stored.map(str::to_string));
        match e.kind {
            Kind::S3 => Stop::S3(S3Stop::Refused { reason, stored }),
            _ => Stop::Ftp(FtpStop::Refused { reason, stored }),
        }
    }

    /// The question before the sign-in and the strip name the account that will be used: the saved credential's.
    #[test]
    fn the_credentials_own_name_is_the_one_shown() {
        for mut e in entries() {
            let dir = tempfile::tempdir().unwrap();
            e.credential = Some("admin".into());
            let mut s = signin(&e, dir.path());
            assert!(s.label().starts_with("the-admin@"), "{}", s.label());
            assert!(starts(&s.begin(false)));
            assert!(s.label().starts_with("the-admin@"), "{}", s.label());
            // Refused: from now on it is the session's name that a secret is typed for.
            s.stopped(refused(&e, Some("admin")));
            assert!(s.label().starts_with("AKIA"), "{}", s.label());

            e.credential = Some("unread".into());
            let mut s = signin(&e, dir.path());
            let step = s.begin(false);
            assert_eq!(s.unread_for(&step), Some("unread"));
            assert!(s.label().starts_with("files.example"), "{}", s.label());
        }
    }

    /// A certificate that takes another's place in the middle of a connection isn't trusted from its card.
    #[test]
    fn a_swapped_certificate_is_no_first_contact() {
        for e in entries() {
            let dir = tempfile::tempdir().unwrap();
            let mut s = signin(&e, dir.path());
            s.begin(false);
            s.typed(typed(), false);
            worked(&mut s, None);
            s.attempt_over(); // the engine says first that the connection is gone
            assert!(s.ended_by_itself());
            assert!(matches!(
                s.stopped(untrusted(&e)),
                Step::Ask(Ask::Certificate { before: true, .. })
            ));
            assert!(s.trust(PIN, false).is_none());
            // The user connects anew: the ordinary question.
            s.begin(false);
            s.typed(typed(), false);
            s.stopped(untrusted(&e));
            assert!(s.trust(PIN, false).is_some());
            worked(&mut s, None);
            assert!(matches!(
                s.stopped(changed(&e)),
                Step::Ask(Ask::Changed { before: true, .. })
            ));
            assert!(!s.can_replace());
        }
    }

    /// Only the session's own server has a pin to replace, and only where the user decides about certificates.
    #[test]
    fn only_the_sessions_own_certificate_can_be_replaced() {
        let dir = tempfile::tempdir().unwrap();
        for e in entries() {
            let mut s = signin(&e, dir.path());
            s.begin(false);
            s.typed(typed(), false);
            assert!(!s.can_replace());
            s.stopped(changed(&e));
            assert!(s.can_replace());
            s.cancel(Some(Note::PinReplaced));
            assert!(!s.can_replace());
        }
        let [_, mut e] = entries();
        for (addressing, host, port) in [
            (S3Addressing::Path, "other.example", 443),
            (S3Addressing::Path, "files.example", 8443),
            (S3Addressing::VirtualHost, "files.example", 443),
        ] {
            e.s3.addressing = addressing;
            let mut s = signin(&e, dir.path());
            s.begin(false);
            s.typed(typed(), false);
            s.stopped(Stop::S3(S3Stop::CertificateChanged {
                host: host.into(),
                port,
                pinned: [1; 32],
                presented: info(),
            }));
            assert!(!s.can_replace(), "{addressing:?} {host}:{port}");
        }
    }

    /// A pin is for the session's host, whatever host the engine met.
    #[test]
    fn another_hosts_certificate_is_not_pinned() {
        let [_, e] = entries();
        let dir = tempfile::tempdir().unwrap();
        let mut s = signin(&e, dir.path());
        s.begin(false);
        s.typed(typed(), false);
        s.stopped(Stop::S3(S3Stop::Untrusted {
            host: "other.example".into(),
            info: info(),
        }));
        assert!(s.trust(PIN, false).is_none());
        assert!(!dir.path().join("pins.txt").exists());
    }

    /// The saved key is good; the one typed over it on the bucket card wasn't.
    #[test]
    fn a_refused_retyped_key_says_nothing_of_the_saved_one() {
        let [_, mut e] = entries();
        e.credential = Some("other".into());
        let dir = tempfile::tempdir().unwrap();
        let mut s = signin(&e, dir.path());
        s.begin(false);
        s.stopped(Stop::S3(S3Stop::BucketNeeded {
            reason: String::new(),
        }));
        let key = Retyped {
            user: None,
            secret: Secret::from_slice(b"wrong"),
        };
        s.bucket(BucketName::new("right").unwrap(), Some(key), false);
        assert!(matches!(
            s.stopped(refused(&e, None)),
            Step::Ask(Ask::Secret {
                why: Some(Why::Refused { saved: false, .. })
            })
        ));
        let l = started(s.begin(false));
        assert!(matches!(l.password, FtpPassword::Stored { .. }));
    }

    /// The saved login was made, but the session's file couldn't be written: the tab goes on as the session says.
    #[test]
    fn a_login_that_could_not_be_assigned_is_not_the_sessions() {
        for before in [None, Some("old".to_string())] {
            for mut e in entries() {
                e.credential.clone_from(&before);
                let dir = tempfile::tempdir().unwrap();
                let mut s = signin(&e, dir.path());
                s.begin(false);
                s.typed(typed(), false);
                let kept = worked(&mut s, Some(Ok(("new".into(), "label".into())))).unwrap();
                assert!(matches!(kept, Kept::Assign { .. }));
                s.not_assigned("another", None);
                assert_eq!(s.target().credential.as_deref(), Some("new"));
                s.not_assigned("new", before.clone());
                assert_eq!(
                    s.target(),
                    &Target::of(&e).unwrap(),
                    "what the session says"
                );
            }
        }
    }

    /// "Remember" belongs to the session as it was when the button was pressed.
    #[test]
    fn a_remembered_secret_is_not_given_to_an_edited_session() {
        let ok = || Some(Ok(("new".to_string(), "label".to_string())));
        for e in entries() {
            for (edit, assigned) in [
                ("name", true),
                ("host", false),
                ("user", false),
                ("credential", false),
            ] {
                let dir = tempfile::tempdir().unwrap();
                let mut s = signin(&e, dir.path());
                s.begin(false);
                s.typed(typed(), false);
                let mut other = e.clone();
                match edit {
                    "host" => other.host = "other.example".into(),
                    "user" => other.user = Some("another".into()),
                    "credential" => other.credential = Some("admin".into()),
                    _ => other.ftp.folder = Some("/x".into()),
                }
                if edit != "name" || e.kind == Kind::Ftp {
                    assert!(s.retarget(Target::of(&other).unwrap()).is_none());
                }
                let kept = worked(&mut s, ok()).unwrap();
                assert_eq!(matches!(kept, Kept::Assign { .. }), assigned, "{edit}");
                s.begin(false);
                let now = s.target().credential.as_deref();
                assert_eq!(now == Some("new"), assigned, "{edit}");
            }
        }
    }
}
