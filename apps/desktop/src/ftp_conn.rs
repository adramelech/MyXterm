//! The FTP and FTPS side of a [`FileConn`] (PROTO-006, issue #474): the steps from "open this session" to a signed-in
//! connection. A child of `file_conn.rs`, so everything above it (queue, history, questions, views) is the one model
//! every file connection has.
//!
//! The order is fixed, and each step is a question in the remote panel, never a dialog:
//! 1. **Plain FTP** ([`FtpAsk::Plain`]): before the first connection of a saved session on this computer, and before
//!    every one to a PROD host, the user is told that nothing is encrypted (FTP_COMMANDER_R1 Q3).
//! 2. **Who signs in**: anonymous, the session's saved credential, or a password typed here ([`FtpAsk::Password`]). A
//!    credential that asks before each use is sent only after [`FtpAsk::Confirm`], at every connection.
//! 3. **The certificate** (FTPS): judged by the OS trust store or by the pin for exactly this host and port, before
//!    the login name or the password is sent. Unknown: [`FtpAsk::Certificate`]. Another one than the pinned:
//!    [`FtpAsk::Changed`], a stop without "accept once" (Q2). The pins live in the file RDP and VNC use, under their
//!    own scope.
//!
//! A typed password is held (zeroized on drop) only while its own attempt runs, the certificate question included.
//! Off PROD the engine may sign in once more by itself after the connection broke; on PROD only the user does
//! ([`myxterm_files::Files::set_ftp_prod`]).

use super::{Conn, ConnEvent, FileConn, Source};
use gpui::Context;
use myxterm_files::ftp_signin::{self, FtpPassword, FtpVault, Remember};
use myxterm_files::{Caps, Files, FtpLogin, FtpSignedIn, FtpStop, FtpWho};
use myxterm_ftp::{CertInfo, CertPin, Config, Security};
use myxterm_l10n::tr;
use myxterm_sessions::Entry;
use myxterm_sessions::ftp::{DEFAULT_PORT, FtpMode};
use myxterm_vault::Secret;
use myxterm_vault::remember::Offer;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

/// The pins of FTPS servers in the shared pin file: a certificate trusted for RDP or VNC is not trusted here.
pub(crate) const PIN_SCOPE: &str = "ftps";

/// Where an FTP connection goes and how: the saved session's own values, never anything read from a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FtpTarget {
    /// The saved session's id (`None`: not saved, so nothing is remembered).
    pub session: Option<String>,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub anonymous: bool,
    pub mode: FtpMode,
    /// The folder shown first.
    pub folder: Option<String>,
    /// The session's saved credential, by id.
    pub credential: Option<String>,
}

impl FtpTarget {
    /// The target of a saved FTP session, or why it can't be opened.
    pub(crate) fn of(e: &Entry) -> Result<FtpTarget, String> {
        let host = e.host.trim();
        if host.is_empty() {
            return Err(tr!("the session has no host").into());
        }
        // The host goes into a pin line and a credential scope: a name or an address, nothing else.
        // ASCII only: a look-alike letter must not make another host of it than the one the user reads.
        if !host.is_ascii() {
            return Err(tr!(
                "the host has letters outside a-z: type an international name in its xn-- form"
            )
            .into());
        }
        if !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'))
        {
            return Err(tr!("the host has characters no host name has").into());
        }
        let filled = |s: &Option<String>| {
            s.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        Ok(FtpTarget {
            session: (!e.id.is_empty()).then(|| e.id.clone()),
            host: host.to_string(),
            port: e.port.unwrap_or(DEFAULT_PORT),
            user: filled(&e.user),
            anonymous: e.ftp.anonymous,
            mode: e.ftp.mode,
            folder: filled(&e.ftp.folder).filter(|f| myxterm_sessions::ftp::valid_folder(f)),
            credential: (!e.ftp.anonymous).then(|| filled(&e.credential)).flatten(),
        })
    }

    pub(crate) fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// This server's line in the pin file, without the fingerprint: the key as the store writes it.
    pub(crate) fn pin_line(&self) -> String {
        format!(
            "{PIN_SCOPE} {}:{}",
            self.host.to_ascii_lowercase(),
            self.port
        )
    }

    /// `user@host:port` as the identity strip shows it. `user`: who really signed in, once known.
    fn label(&self, user: Option<&str>) -> String {
        let user = if self.anonymous {
            Some("anonymous") // l10n: not-ui login name
        } else {
            user.or(self.user.as_deref())
        };
        match user {
            Some(u) => format!("{u}@{}", self.address()),
            None => self.address(),
        }
    }

    pub(crate) fn plain(&self) -> bool {
        self.mode == FtpMode::Plain
    }

    fn config(&self) -> Config {
        let security = match self.mode {
            FtpMode::ExplicitTls => Security::ExplicitTls,
            FtpMode::Plain => Security::Unencrypted,
        };
        let mut c = Config::new(self.host.clone(), security);
        c.port = self.port;
        c
    }

    /// The key of "plain FTP was agreed to on this computer": the session and where it goes. Another host or port is
    /// another question.
    fn plain_key(&self) -> Option<String> {
        let id = self.session.as_deref()?;
        Some(format!("{id}|{}", self.address().to_ascii_lowercase()))
    }
}

/// What the remote panel asks before (or instead of) connecting. Nothing was sent to the server unless a text says so.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FtpAsk {
    /// Nothing runs; Connect starts at the first step. With a line saying why it stopped.
    Connect { note: Option<String> },
    /// Plain FTP: nothing is encrypted.
    Plain,
    /// A password is needed; `why`: what became of the last one.
    Password { why: Option<String> },
    /// The saved credential asks before each use. `imported`: no server has accepted it yet.
    Confirm { label: String, imported: bool },
    /// The server's certificate isn't trusted. Nothing was sent.
    Certificate(Box<CertInfo>),
    /// It isn't the one that was trusted. Nothing was sent.
    Changed {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
}

/// A password typed on the card, for one attempt.
struct Typed {
    user: String,
    /// Zeroized on drop.
    password: Secret,
    remember: Option<Remember>,
}

/// The FTP part of a connection's state.
pub(crate) struct FtpState {
    pub target: FtpTarget,
    /// The session was edited meanwhile: used from the next connection on.
    next: Option<FtpTarget>,
    /// What the server can do, and who is signed in: `None` while not connected.
    pub signed: Option<FtpSignedIn>,
    /// Step 1 was agreed to for this attempt; the value is whether it was as PROD.
    plain_ok: Option<bool>,
    typed: Option<Typed>,
    /// The credential the user agreed to send, for this attempt only.
    confirmed: Option<String>,
    /// The saved credential isn't used any more in this tab, and why.
    credential_off: Option<String>,
    vault: Arc<dyn FtpVault>,
}

impl FtpState {
    fn new(target: FtpTarget) -> FtpState {
        FtpState {
            target,
            next: None,
            signed: None,
            plain_ok: None,
            typed: None,
            confirmed: None,
            credential_off: None,
            vault: crate::ssh_tab::ftp_vault(),
        }
    }
}

/// Which saved plain-FTP sessions the user agreed to on this computer (`ftp-plain-consent.toml` in MyXterm's config
/// folder, never the session file: an imported or shared session brings no agreement).
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlainConsent {
    #[serde(default)]
    agreed: BTreeSet<String>,
}

/// Most records kept.
const MAX_CONSENT: usize = 4096;

impl PlainConsent {
    fn path() -> Option<PathBuf> {
        myxterm_paths::config_dir().map(|d| d.join("ftp-plain-consent.toml"))
    }

    /// Nothing agreed to when the file is missing or unreadable.
    fn load() -> PlainConsent {
        Self::path()
            .and_then(|p| myxterm_paths::store::read(&p).ok().flatten())
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Records `key`. A record that can't be written only means being asked again.
    fn agree(key: String) {
        let mut c = Self::load();
        if c.agreed.len() >= MAX_CONSENT || !c.agreed.insert(key) {
            return;
        }
        let (Some(path), Ok(text)) = (Self::path(), toml::to_string(&c)) else {
            return;
        };
        if let Some(dir) = path.parent()
            && myxterm_paths::store::ensure_private_dir(dir).is_ok()
        {
            let _ = myxterm_paths::store::write_atomic(&path, text.as_bytes(), false);
        }
    }
}

/// The pin for `t`, or the card's text when the pin file can't be trusted to tell (never "no pin").
fn stored_pin(t: &FtpTarget) -> Result<Option<CertPin>, String> {
    match crate::rdp_view::pins_path() {
        Some(p) => crate::rdp_view::pin_in_scope(&p, PIN_SCOPE, &t.host, t.port)
            .map(|pin| pin.map(CertPin)),
        None => Ok(None),
    }
}

impl FileConn {
    /// An FTP or FTPS connection of its own (no terminal). Nothing connects yet: [`FileConn::ftp_connect`] does.
    pub(crate) fn new_ftp(
        target: FtpTarget,
        environment: Option<String>,
        cx: &mut Context<Self>,
    ) -> FileConn {
        let label = target.label(None);
        let mut c = FileConn::blank(Some(Source::Ftp), label, environment, cx);
        c.conn = Conn::Asking(Box::new(FtpAsk::Connect { note: None }));
        c.ftp = Some(FtpState::new(target));
        c
    }

    /// The FTP state; `None` for a connection over SSH.
    pub(crate) fn ftp(&self) -> Option<&FtpState> {
        self.ftp.as_ref()
    }

    /// What the back end can guarantee, where it says so (FTP only).
    pub(crate) fn ftp_caps(&self) -> Option<Caps> {
        Some(self.ftp.as_ref()?.signed.as_ref()?.caps)
    }

    #[cfg(test)]
    pub(crate) fn set_ftp_vault(&mut self, vault: Arc<dyn FtpVault>) {
        if let Some(f) = self.ftp.as_mut() {
            f.vault = vault;
        }
    }

    /// A typed password or a yes to a saved one is held for a sign-in.
    #[cfg(test)]
    pub(crate) fn ftp_holds_login(&self) -> bool {
        self.ftp
            .as_ref()
            .is_some_and(|f| f.typed.is_some() || f.confirmed.is_some())
    }

    /// The question on screen, if there is one.
    pub(crate) fn ftp_ask(&self) -> Option<&FtpAsk> {
        match &self.conn {
            Conn::Asking(a) => Some(a.as_ref()),
            _ => None,
        }
    }

    fn ask(&mut self, a: FtpAsk, cx: &mut Context<Self>) {
        self.conn = Conn::Asking(Box::new(a));
        cx.emit(ConnEvent::State);
        cx.notify();
    }

    /// The user asked to connect (opened the session, pressed Connect or Reconnect): from the first step, with
    /// nothing carried over from an earlier attempt but a refused credential.
    pub(crate) fn ftp_connect(&mut self, cx: &mut Context<Self>) {
        self.reset(tr!("the connection ended"));
        let Some(f) = self.ftp.as_mut() else { return };
        f.plain_ok = None;
        f.typed = None;
        f.confirmed = None;
        f.signed = None;
        if let Some(next) = f.next.take() {
            if next.credential != f.target.credential {
                f.credential_off = None;
            }
            f.target = next;
        }
        self.label = f.target.label(None);
        self.ftp_step(cx);
    }

    /// Stops an attempt, or puts a question away: nothing runs and nothing typed is kept.
    pub(crate) fn ftp_cancel(&mut self, note: Option<String>, cx: &mut Context<Self>) {
        self.reset(tr!("the connection ended"));
        if let Some(f) = self.ftp.as_mut() {
            f.typed = None;
            f.confirmed = None;
            f.plain_ok = None;
            f.signed = None;
        }
        self.ask(FtpAsk::Connect { note }, cx);
    }

    /// The attempt ended without an answer to a question (the connection was lost, maybe right after the sign-in):
    /// nothing typed or agreed to outlives it.
    pub(super) fn ftp_attempt_over(&mut self) {
        if let Some(f) = self.ftp.as_mut() {
            f.typed = None;
            f.confirmed = None;
            f.plain_ok = None;
            f.signed = None;
        }
    }

    /// The next step of the module's list, from what is known now.
    fn ftp_step(&mut self, cx: &mut Context<Self>) {
        let prod = self.is_prod();
        let Some(f) = self.ftp.as_mut() else { return };
        if f.target.plain() {
            // On PROD it is asked before every connection; an answer given before the session became PROD is none.
            let agreed = match f.plain_ok {
                Some(as_prod) => as_prod || !prod,
                None => {
                    !prod
                        && f.target
                            .plain_key()
                            .is_some_and(|k| PlainConsent::load().agreed.contains(&k))
                }
            };
            if !agreed {
                return self.ask(FtpAsk::Plain, cx);
            }
        }
        let (user, who) = if f.target.anonymous {
            (String::new(), FtpWho::Anonymous)
        } else if let Some(t) = &f.typed {
            let password = Secret::from_slice(t.password.expose());
            let remember = t.remember.clone();
            (
                t.user.clone(),
                FtpWho::Password(FtpPassword::Typed { password, remember }),
            )
        } else if let (Some(id), None) = (&f.target.credential, &f.credential_off) {
            let credential = id.clone();
            let confirmed = f.confirmed.as_deref() == Some(id);
            // The index can't be read: the engine asks the same again before the release, and says why.
            if !confirmed && let Ok(Some(ask)) = f.vault.asks_first(id) {
                let ask = FtpAsk::Confirm {
                    label: ask.label,
                    imported: !ask.every_time,
                };
                return self.ask(ask, cx);
            }
            (
                f.target.user.clone().unwrap_or_default(),
                FtpWho::Password(FtpPassword::Stored {
                    credential,
                    confirmed,
                }),
            )
        } else {
            let why = f.credential_off.clone();
            return self.ask(FtpAsk::Password { why }, cx);
        };
        let mut config = f.target.config();
        if !f.target.plain() {
            match stored_pin(&f.target) {
                Ok(pin) => config.pinned_cert = pin,
                Err(note) => return self.ftp_cancel(Some(note), cx),
            }
        }
        let login = FtpLogin {
            config,
            user,
            who,
            prod,
            vault: f.vault.clone(),
        };
        let label = self.label.clone();
        self.run(|notify| Files::start_ftp_sign_in(login, label, notify), cx);
    }

    /// "Continue without encryption" (on PROD the card asked for the second press).
    pub(crate) fn ftp_agree_plain(&mut self, cx: &mut Context<Self>) {
        if self.ftp_ask() != Some(&FtpAsk::Plain) {
            return;
        }
        let prod = self.is_prod();
        let Some(f) = self.ftp.as_mut() else { return };
        f.plain_ok = Some(prod);
        if !prod && let Some(k) = f.target.plain_key() {
            PlainConsent::agree(k);
        }
        self.ftp_step(cx);
    }

    /// "Send it" on the confirm card (on PROD the card asked for the second press): this credential, this attempt.
    pub(crate) fn ftp_confirm(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.ftp_ask(), Some(FtpAsk::Confirm { .. })) {
            return;
        }
        let Some(f) = self.ftp.as_mut() else { return };
        f.confirmed = f.target.credential.clone();
        self.ftp_step(cx);
    }

    /// Whether the password card offers "Remember this password". Not for a session that has a saved credential
    /// already (that one is updated in Credentials, so there is never a second one for the same login).
    pub(crate) fn ftp_remember_offer(&self) -> Offer {
        let Some(f) = &self.ftp else {
            return Offer::NotOffered("");
        };
        let saved = f.target.session.is_some() && f.target.credential.is_none();
        ftp_signin::remember_offer(&f.target.config(), saved, self.is_prod())
    }

    /// The password card's Sign in. `remember`: ticked; `unencrypted`: "may be sent unencrypted" ticked too.
    pub(crate) fn ftp_sign_in(
        &mut self,
        user: String,
        password: Secret,
        remember: bool,
        unencrypted: bool,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.ftp_ask(), Some(FtpAsk::Password { .. })) {
            return;
        }
        let offered = self.ftp_remember_offer().is_offered();
        let Some(f) = self.ftp.as_mut() else { return };
        let remember = match &f.target.session {
            Some(id) if remember && offered => Some(Remember {
                session: id.clone(),
                allow_unencrypted: unencrypted,
            }),
            _ => None,
        };
        self.label = f.target.label(Some(&user));
        f.typed = Some(Typed {
            user,
            password,
            remember,
        });
        self.ftp_step(cx);
    }

    /// "Trust for this host and port": pins the certificate on the card and goes on. An existing pin is never replaced
    /// from here.
    pub(crate) fn ftp_trust(&mut self, sha256: [u8; 32], cx: &mut Context<Self>) {
        // Exactly the certificate the user read on the card.
        if !matches!(self.ftp_ask(), Some(FtpAsk::Certificate(i)) if i.sha256 == sha256) {
            return;
        }
        let pin = myxterm_tlstrust::CertPin(sha256);
        let Some(f) = &self.ftp else { return };
        let t = &f.target;
        let saved = crate::rdp_view::pins_path()
            .ok_or_else(|| tr!(ctx = "data folder", "no data folder").to_string())
            .and_then(|p| {
                myxterm_tlstrust::pins::PinStore::open(&p)
                    .and_then(|mut s| s.insert_new(PIN_SCOPE, &t.host, t.port, pin))
                    .map_err(|e| e.to_string())
            });
        match saved {
            Ok(true) => self.ftp_step(cx),
            Ok(false) => {
                let note = tr!(
                    safety,
                    "A certificate is already trusted for {address}. MyXterm doesn't replace it from here: connect again, and if the certificate changed, follow the changed-certificate card.",
                    address = t.address()
                );
                self.ftp_cancel(Some(note), cx);
            }
            Err(e) => {
                let note = tr!(safety, "Couldn't save the trusted certificate: {e}", e = e);
                self.ftp_cancel(Some(note), cx);
            }
        }
    }

    /// The saved session was edited. The environment is applied at once elsewhere ([`FileConn::set_environment`]);
    /// where and how it connects changes only when nothing is connected, else from the next connection on.
    pub(crate) fn set_ftp_target(&mut self, target: FtpTarget, cx: &mut Context<Self>) {
        let Some(f) = self.ftp.as_mut() else { return };
        if f.next.as_ref().unwrap_or(&f.target) == &target {
            return;
        }
        f.next = Some(target);
        if matches!(self.conn, Conn::Asking(_)) {
            // The question on screen named the old target.
            let note = tr!("The session was changed. Connect uses the new settings.");
            let next = f.next.take();
            if let Some(next) = next {
                f.credential_off = None;
                f.target = next;
            }
            self.label = f.target.label(None);
            self.ftp_cancel(Some(note.into()), cx);
        }
    }

    /// The environment changed while the connection is open (see [`FileConn::set_environment`]).
    pub(super) fn ftp_environment_changed(&mut self, cx: &mut Context<Self>) {
        if self.ftp.is_none() {
            return;
        }
        let prod = self.is_prod();
        if let Some(c) = &self.client {
            c.set_ftp_prod(prod);
        }
        // A sign-in under way was started by the rules of the old environment.
        if prod && matches!(self.conn, Conn::Starting) {
            let note = tr!(
                safety,
                "This session is PROD now: nothing more was sent. Connect starts again."
            );
            self.ftp_cancel(Some(note.into()), cx);
        }
    }

    pub(super) fn ftp_signed_in(&mut self, s: FtpSignedIn, cx: &mut Context<Self>) {
        let Some(f) = self.ftp.as_mut() else { return };
        f.typed = None; // wiped: the engine keeps what it needs
        f.confirmed = None;
        self.label = f.target.label(Some(&s.user));
        match (&s.remembered, &f.target.session) {
            (Some(Ok((credential, label))), Some(session)) => {
                f.target.credential = Some(credential.clone());
                f.credential_off = None;
                cx.emit(ConnEvent::AssignCredential {
                    session: session.clone(),
                    credential: credential.clone(),
                    label: label.clone(),
                });
            }
            (Some(Err(why)), _) => {
                let why = why.trim_end_matches('.');
                cx.emit(ConnEvent::Notice(tr!(
                    "Couldn't save the password: {reason}; you're connected anyway",
                    reason = why
                )));
            }
            _ => {}
        }
        if s.unencrypted_credential {
            // The credential allows it ("may be sent unencrypted"); it is said each time all the same.
            cx.emit(ConnEvent::Notice(
                tr!(
                    safety,
                    "The saved password was sent unencrypted (plain FTP)."
                )
                .into(),
            ));
        }
        f.signed = Some(s);
    }

    /// The sign-in failed, or the connection is over for good.
    pub(super) fn ftp_stopped(&mut self, stop: FtpStop, cx: &mut Context<Self>) {
        self.reset(&stop.reason());
        let Some(f) = self.ftp.as_mut() else { return };
        f.signed = None;
        // The certificate question is the one stop the typed password (or the yes to the saved one) waits for: it
        // hasn't been sent.
        if !matches!(stop, FtpStop::Untrusted(_)) {
            f.typed = None;
            f.confirmed = None;
        }
        let ask = match stop {
            FtpStop::Untrusted(info) => FtpAsk::Certificate(info),
            FtpStop::CertificateChanged { pinned, presented } => {
                FtpAsk::Changed { pinned, presented }
            }
            FtpStop::Refused { reason, stored } => {
                let why = if stored.is_some()
                    || f.target.credential.is_some() && f.credential_off.is_none()
                {
                    let why = tr!(
                        "The server refused the saved password ({reason}). It isn't sent again until you update it in Credentials.",
                        reason = reason
                    );
                    f.credential_off = Some(why.clone());
                    why
                } else {
                    tr!("The server refused the login: {reason}", reason = reason)
                };
                FtpAsk::Password { why: Some(why) }
            }
            FtpStop::Vault { reason } => {
                let why = tr!(
                    "The saved credential can't be used here, and nothing was sent: {reason}",
                    reason = reason
                );
                f.credential_off = Some(why.clone());
                FtpAsk::Password { why: Some(why) }
            }
            FtpStop::Failed { reason } => {
                self.conn = Conn::Unavailable(reason);
                cx.emit(ConnEvent::State);
                cx.notify();
                return;
            }
        };
        self.ask(ask, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(host: &str) -> Result<FtpTarget, String> {
        FtpTarget::of(&Entry {
            host: host.into(),
            kind: myxterm_sessions::Kind::Ftp,
            ..Entry::default()
        })
    }

    /// The changed-certificate card names the line to remove as the store writes it, IPv6 (no brackets) included.
    #[test]
    fn the_pin_line_on_the_card_is_the_one_in_the_file() {
        let dir = std::env::temp_dir().join(format!("mx-ftp-pinline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cert_pins.txt");
        for host in ["2001:db8::1", "Files.Example.net", "192.0.2.7"] {
            let t = target(host).unwrap();
            myxterm_tlstrust::pins::PinStore::open(&path)
                .unwrap()
                .insert_new(
                    PIN_SCOPE,
                    &t.host,
                    t.port,
                    myxterm_tlstrust::CertPin([7; 32]),
                )
                .unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let line = t.pin_line();
            assert!(
                text.lines().any(|l| l.starts_with(&format!("{line} "))),
                "{line}: {text}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_host_is_ascii_only() {
        assert!(target("ftp.example.net").is_ok());
        assert!(target("xn--mller-kva.example").is_ok());
        for bad in [
            "m\u{fc}ller.example",
            "\u{430}pple.example",
            "a b",
            "a/b",
            "",
        ] {
            assert!(target(bad).is_err(), "{bad}");
        }
    }
}
