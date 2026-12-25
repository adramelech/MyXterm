//! The steps and what is held between them (see the crate's text).

use crate::consent::Consent;
use crate::target::{Place, Target};
use myxterm_files::ftp_signin::{FtpPassword, FtpVault, Remember};
use myxterm_files::{Caps, Event, Files, FtpLogin, FtpSignedIn, FtpStop, FtpWho};
use myxterm_files::{S3Login, S3SignedIn, S3Stop};
use myxterm_s3::BucketName;
use myxterm_sessions::ftp::FtpMode;
use myxterm_tlstrust::pins::{Lookup, PinStore};
use myxterm_tlstrust::{CertInfo, CertPin};
use myxterm_vault::Secret;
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
    /// The certificate of `host` isn't trusted. The login wasn't used.
    Certificate { host: String, info: Box<CertInfo> },
    /// It isn't the one that was trusted. The login wasn't used.
    Changed {
        host: String,
        pinned: [u8; 32],
        presented: Box<CertInfo>,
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
    /// `None`: there is no data folder.
    PinNotSaved { error: Option<String> },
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
}

impl From<FtpSignedIn> for SignedIn {
    fn from(s: FtpSignedIn) -> SignedIn {
        SignedIn {
            caps: s.caps,
            user: s.user,
            unencrypted_credential: s.unencrypted_credential,
            remembered: s.remembered,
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

/// Where the answers that outlive a connection are kept. `None`: nowhere, so they are asked for again.
#[derive(Debug, Clone, Default)]
pub struct Records {
    /// The certificate pins all protocols share, each under its own scope.
    pub pins: Option<PathBuf>,
    /// Agreements to go on without encryption.
    pub consent: Option<PathBuf>,
}

/// The sign-in state of one files-only connection.
pub struct SignIn {
    target: Target,
    /// The session was edited meanwhile: used from the next connection on.
    next: Option<Target>,
    signed: Option<SignedIn>,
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
            pinned: false,
            asked: Some(Ask::Connect { note: None }),
            plain_ok: None,
            typed: None,
            confirmed: None,
            credential_off: None,
            bucket: None,
            vault,
            records,
        }
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    /// Who is signed in and what the server can do; `None` while not connected.
    pub fn signed(&self) -> Option<&SignedIn> {
        self.signed.as_ref()
    }

    /// The server is known by a certificate the user trusted, not by the computer's own list.
    pub fn pinned(&self) -> bool {
        self.signed.is_some() && self.pinned
    }

    /// S3: the region of the session. (The one the bucket really is in takes its place here once the engine tells it.)
    pub fn region(&self) -> Option<&str> {
        match &self.target.place {
            Place::S3 { endpoint, .. } => Some(endpoint.region().as_str()),
            Place::Ftp { .. } => None,
        }
    }

    pub fn asked(&self) -> Option<&Ask> {
        self.asked.as_ref()
    }

    /// The identity strip's text ([`Target::label`]), with the name typed on the card and the bucket typed there.
    pub fn label(&self) -> String {
        let user = (self.signed.as_ref().map(|s| s.user.as_str()))
            .or(self.typed.as_ref().map(|t| t.user.as_str()));
        let mut t = self.target.clone();
        if let (Place::S3 { bucket, .. }, Some((b, _))) = (&mut t.place, &self.bucket)
            && bucket.is_none()
        {
            *bucket = Some(b.clone());
        }
        t.label(user)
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
        self.bucket = self.bucket.take().filter(|(_, taken)| *taken);
    }

    /// The user asked to connect: from the first step, with nothing carried over from an earlier attempt but a refused
    /// credential.
    pub fn begin(&mut self, prod: bool) -> Step {
        self.attempt_over();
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
        self.confirmed = self.target.credential.clone();
        Some(self.step(prod))
    }

    /// The sign-in card was filled in.
    pub fn typed(&mut self, typed: Typed, prod: bool) -> Option<Step> {
        if !matches!(self.asked, Some(Ask::Secret { .. })) {
            return None;
        }
        self.typed = Some(typed);
        Some(self.step(prod))
    }

    /// The bucket card was filled in.
    pub fn bucket(&mut self, name: BucketName, prod: bool) -> Option<Step> {
        if !matches!(self.asked, Some(Ask::Bucket { .. })) {
            return None;
        }
        self.bucket = Some((name, false));
        Some(self.step(prod))
    }

    /// "Trust": pins the certificate the user read, and goes on. An existing pin is never replaced from here.
    pub fn trust(&mut self, sha256: [u8; 32], prod: bool) -> Option<Step> {
        if !matches!(&self.asked, Some(Ask::Certificate { info, .. }) if info.sha256 == sha256)
            || !self.target.can_pin()
        {
            return None;
        }
        let (host, port) = self.target.host_port();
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

    /// The server took the login. Returns the saved session and its new credential (id, label), when one was stored.
    pub fn signed_in(&mut self, s: SignedIn) -> Option<(String, String, String)> {
        self.asked = None;
        self.typed = None; // wiped: the engine keeps what it needs
        self.confirmed = None;
        if let Some((_, taken)) = &mut self.bucket {
            *taken = true;
        }
        let new = match (&s.remembered, &self.target.session) {
            (Some(Ok((id, label))), Some(session)) => {
                self.target.credential = Some(id.clone());
                self.credential_off = None;
                Some((session.clone(), id.clone(), label.clone()))
            }
            _ => None,
        };
        self.signed = Some(s);
        new
    }

    /// The sign-in failed, or the connection is over for good.
    pub fn stopped(&mut self, stop: Stop) -> Step {
        self.signed = None;
        let ftp_host = self.target.host_port().0;
        // The certificate and the bucket question are the two stops that the typed secret (or the yes to the saved one)
        // waits for.
        match stop {
            Stop::Ftp(FtpStop::Untrusted(info)) => self.ask(Ask::Certificate {
                host: ftp_host,
                info,
            }),
            Stop::S3(S3Stop::Untrusted { host, info }) => self.ask(Ask::Certificate { host, info }),
            // The engine asks for what `plain_agreed` should have settled: the card again, with what was typed.
            Stop::S3(S3Stop::PlainHttp) => {
                self.plain_ok = None;
                self.ask(Ask::Plain)
            }
            Stop::S3(S3Stop::BucketNeeded { .. }) => self.ask(Ask::Bucket { why: None }),
            // Most likely the name that was just typed: no need to type the secret again for another one.
            Stop::S3(S3Stop::Failed { reason })
                if self.holds_login() && matches!(self.bucket, Some((_, false))) =>
            {
                self.ask(Ask::Bucket { why: Some(reason) })
            }
            Stop::Ftp(FtpStop::CertificateChanged { pinned, presented }) => {
                self.changed(ftp_host, pinned, presented)
            }
            Stop::S3(S3Stop::CertificateChanged {
                host,
                pinned,
                presented,
            }) => self.changed(host, pinned, presented),
            Stop::Ftp(FtpStop::Refused { reason, stored })
            | Stop::S3(S3Stop::Refused { reason, stored }) => {
                self.forget_login();
                let saved = stored.is_some()
                    || self.target.credential.is_some() && self.credential_off.is_none();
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

    fn changed(&mut self, host: String, pinned: [u8; 32], presented: Box<CertInfo>) -> Step {
        self.forget_login();
        self.ask(Ask::Changed {
            host,
            pinned,
            presented,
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
    use myxterm_sessions::s3::{S3Security, S3Service};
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
        assert!(s.bucket(name("early"), false).is_none(), "not asked yet");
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
            bucket_of(&s.bucket(name("wrong"), false).unwrap()).as_deref(),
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
        s.bucket(name("right"), false).unwrap();
        assert!(s.label().ends_with("/right"), "{}", s.label());
        s.signed_in(SignedIn {
            caps: caps(),
            user: "u".into(),
            unencrypted_credential: false,
            remembered: None,
        });
        // It worked, so the next connection uses it; one that never worked is asked for again.
        s.begin(false);
        assert_eq!(
            bucket_of(&s.typed(typed(), false).unwrap()).as_deref(),
            Some("right")
        );
        assert!(matches!(s.stopped(failed()), Step::Failed(_)));
    }
}
