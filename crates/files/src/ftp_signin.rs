//! FTP / FTPS sign-in with stored and remembered passwords (PROTO-006 with VAULT_R1 §5).
//!
//! The rules, on top of [`myxterm_vault::remember`]:
//! - **FTPS** ([`Security::ExplicitTls`]): a connection only exists after the certificate was verified by the OS (or
//!   the configured roots) or matched the user's pin for exactly this host:port, so "Remember this password" is
//!   offered freely (unticked), and a stored credential is released as for SSH.
//! - **Plain FTP** ([`Security::Unencrypted`]): the password crosses the network in clear text. "Remember" is offered
//!   only together with the explicit per-credential choice "may be sent unencrypted" ([`Remember::allow_unencrypted`]
//!   must be the user's tick), never for a PROD session; a stored credential is released only if its keychain record
//!   carries that flag and names this host, never to PROD. [`SignedIn::unencrypted_credential`] tells the identity
//!   strip to say so.
//! - A typed password is held until the server accepted the login, then stored scoped to exactly this host; on any
//!   failure it is wiped. A stored password the server refuses is marked rejected and **never retried**: the caller
//!   gets [`SignInError::StoredRejected`] and asks the user.
//! - A credential that asks before each use ("Confirm before use", or an import no server has accepted yet) is released
//!   only when the caller says a person just agreed ([`FtpPassword::Stored::confirmed`]); the vault leaves that rule to
//!   its callers, so it is checked here again, right before the release. What was confirmed once is never sent by
//!   itself: [`SignedIn::credentials`] is `None` for "Confirm before use".
//! - The keychain is read and written on the blocking pool, never on the caller's (UI) thread.

use myxterm_ftp::{Config, Credentials, Error as FtpError, Password, Security, Session};
use myxterm_vault::remember::{Channel, Held, Offer};
use myxterm_vault::{CredentialStore, Destination, Release, SecretStore};
use std::sync::{Arc, Mutex};

/// The credential store as FTP sign-in uses it. Implemented for a locked [`CredentialStore`]; the app adds its
/// process-wide rejected marks.
pub trait FtpVault: Send + Sync + 'static {
    /// Whether a person is asked before each use of the credential. Reads the index only, never the keychain. `None`
    /// for a credential that isn't there: the release says so.
    fn asks_first(&self, id: &str) -> Result<Option<AskFirst>, myxterm_vault::Error>;
    /// The credential's own login name (S3: access key ID), which wins over the session's: what a question before the
    /// sign-in must name. Never waits for the system's keychain, so it may not be known yet.
    fn login_name(&self, id: &str) -> LoginName;
    fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release, myxterm_vault::Error>;
    fn mark_rejected(&self, id: &str);
    /// A server accepted it: an imported one is like any other from now on.
    fn accepted(&self, id: &str);
    fn remember(&self, held: Held) -> Result<(String, String), myxterm_vault::Error>;
}

/// Whose login a stored credential is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginName {
    Own(String),
    /// It has none: the session's is used.
    Sessions,
    /// Its record wasn't read (yet).
    Unread,
}

impl LoginName {
    pub fn of(c: &myxterm_vault::Credential) -> LoginName {
        (c.username.clone()).map_or(LoginName::Sessions, LoginName::Own)
    }
}

/// A credential that is sent only when a person agrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskFirst {
    pub label: String,
    /// "Confirm before use": at every use. Else it is an import no server has accepted yet.
    pub every_time: bool,
}

impl AskFirst {
    /// What a credential's index row says.
    pub fn of(row: &myxterm_vault::IndexEntry) -> Option<AskFirst> {
        row.asks_first().then(|| AskFirst {
            label: row.label.clone(),
            every_time: row.require_presence,
        })
    }
}

impl<S: SecretStore + 'static> FtpVault for Mutex<CredentialStore<S>> {
    fn asks_first(&self, id: &str) -> Result<Option<AskFirst>, myxterm_vault::Error> {
        let s = self.lock().unwrap_or_else(|p| p.into_inner());
        Ok(s.get(id).and_then(AskFirst::of))
    }

    /// Reads the record: for a store that answers at once (tests). The app has its own.
    fn login_name(&self, id: &str) -> LoginName {
        let s = self.lock().unwrap_or_else(|p| p.into_inner());
        (s.details(id)).map_or(LoginName::Unread, |c| LoginName::of(&c))
    }

    fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release, myxterm_vault::Error> {
        self.lock()
            .unwrap_or_else(|p| p.into_inner())
            .release_to(id, to)
    }

    fn mark_rejected(&self, id: &str) {
        self.lock()
            .unwrap_or_else(|p| p.into_inner())
            .mark_rejected(id);
    }

    fn accepted(&self, id: &str) {
        let _ = self.lock().unwrap_or_else(|p| p.into_inner()).accepted(id);
    }

    fn remember(&self, held: Held) -> Result<(String, String), myxterm_vault::Error> {
        held.store(&mut self.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

/// The channel an FTP config protects the password with.
pub fn channel(config: &Config) -> Channel {
    match config.security {
        // No TLS session exists without a verified or pinned certificate (crates/ftp refuses otherwise).
        Security::ExplicitTls => Channel::Authenticated,
        Security::Unencrypted => Channel::Unencrypted,
    }
}

/// Whether the FTP sign-in card offers "Remember this password" (and whether it must also ask "may be sent
/// unencrypted").
pub fn remember_offer(config: &Config, saved_session: bool, prod: bool) -> Offer {
    myxterm_vault::remember::offer(channel(config), saved_session, prod)
}

/// "Remember this password" ticked on the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remember {
    /// The saved session the new credential is assigned to.
    pub session: String,
    /// Plain FTP: the user ticked "may be sent unencrypted" too. Ignored (false) for FTPS.
    pub allow_unencrypted: bool,
}

/// Where the password comes from.
pub enum FtpPassword {
    /// Typed into the card (zeroized on drop). `remember`: the box was ticked.
    Typed {
        password: myxterm_vault::Secret,
        remember: Option<Remember>,
    },
    /// The saved session's credential. `confirmed`: a person just agreed to this use of it.
    Stored { credential: String, confirmed: bool },
}

/// "Remember" of a password the server just accepted, not written yet: the caller stores it once the connection is
/// really there, so a credential is never stored without being reported.
pub struct ToRemember(Option<Result<Held, String>>);

impl ToRemember {
    pub(crate) fn nothing() -> ToRemember {
        ToRemember(None)
    }

    pub(crate) fn refused(why: &str) -> ToRemember {
        ToRemember(Some(Err(why.into())))
    }

    /// Writes it, on the blocking pool. `None`: the box wasn't ticked. Else the new credential (id, label) to assign to
    /// the saved session, or why nothing was stored (shown in the pane; never retried).
    pub async fn store<V: FtpVault + ?Sized>(
        self,
        vault: &Arc<V>,
    ) -> Option<Result<(String, String), String>> {
        Some(match self.0? {
            Ok(held) => {
                let v = vault.clone();
                blocking(move || v.remember(held).map_err(|e| e.to_string())).await
            }
            Err(why) => Err(why),
        })
    }
}

/// A successful sign-in.
pub struct SignedIn {
    pub session: Session,
    /// What it signed in with, for one more login after the connection broke. `None` on PROD: nothing signs in again
    /// there without the user. Nor for a credential that asks before each use.
    pub credentials: Option<Credentials>,
    /// The stored credential it was, for its rejected mark if the server refuses it later.
    pub stored: Option<String>,
    /// The login name the server got (a stored credential's own name wins over the session's).
    pub user: String,
    /// The password went over plain FTP from a stored credential marked "may be sent unencrypted": the identity
    /// strip says so.
    pub unencrypted_credential: bool,
    /// "Remember", when it was ticked: nothing is stored yet.
    pub to_remember: ToRemember,
}

impl std::fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedIn")
            .field("unencrypted_credential", &self.unencrypted_credential)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum SignInError {
    /// The stored credential can't be used here (scope, rejected mark, unencrypted flag, PROD, keychain error).
    /// Nothing was sent; ask for the password.
    Vault(myxterm_vault::Error),
    /// The stored credential asks before each use, and nobody was asked. Nothing was sent.
    NotConfirmed,
    /// The server refused the stored password. It is marked rejected and won't be sent again until it is rotated.
    StoredRejected { credential: String, reason: String },
    /// Connecting or the login failed (a typed password: nothing was stored).
    Ftp(FtpError),
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignInError::Vault(e) => write!(f, "the saved credential can't be used: {e}"),
            SignInError::NotConfirmed => f.write_str(
                "the saved credential asks before each use, and nobody agreed to this one",
            ),
            SignInError::StoredRejected { reason, .. } => write!(
                f,
                "the server rejected the saved password ({reason}); it won't be sent again until you update it in Credentials"
            ),
            SignInError::Ftp(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SignInError {}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => match rt.spawn_blocking(f).await {
            Ok(v) => v,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        },
        Err(_) => f(),
    }
}

/// Where a password or key is about to be used, for the rules every sign-in of this crate shares.
pub(crate) struct Place<'a> {
    pub host: &'a str,
    /// Unless it is the usual one.
    pub port: Option<u16>,
    pub encrypted: bool,
    pub prod: bool,
    /// What the unencrypted form of the protocol is called.
    pub plain: &'static str,
}

/// A stored credential, for this place only, after the "ask first" rule; and whether it asks.
pub(crate) async fn release<V: FtpVault + ?Sized>(
    vault: &Arc<V>,
    credential: &str,
    confirmed: bool,
    place: &Place<'_>,
) -> Result<(Release, Option<AskFirst>), SignInError> {
    let (v, id, host) = (
        vault.clone(),
        credential.to_string(),
        place.host.to_string(),
    );
    let (encrypted, prod) = (place.encrypted, place.prod);
    blocking(move || {
        let asks = v.asks_first(&id).map_err(SignInError::Vault)?;
        if asks.is_some() && !confirmed {
            return Err(SignInError::NotConfirmed);
        }
        let rel = v
            .release_to(
                &id,
                &Destination {
                    user: None,
                    host: &host,
                    encrypted,
                    prod,
                    exact_scope: false,
                    confirmed,
                    in_band: false,
                },
            )
            .map_err(SignInError::Vault)?;
        Ok((rel, asks))
    })
    .await
}

/// Keeps a typed password aside only if the box was ticked where it was offered (unencrypted: with the explicit tick
/// for that).
pub(crate) fn hold(
    password: &myxterm_vault::Secret,
    user: &str,
    remember: Option<&Remember>,
    place: &Place<'_>,
) -> ToRemember {
    let Some(r) = remember else {
        return ToRemember::nothing();
    };
    let channel = if place.encrypted {
        Channel::Authenticated
    } else {
        Channel::Unencrypted
    };
    ToRemember(Some(
        match myxterm_vault::remember::offer(channel, true, place.prod) {
            Offer::Offered {
                needs_unencrypted_consent: true,
            } if !r.allow_unencrypted => Err(format!(
                "{}: tick \u{201c}May be sent unencrypted\u{201d} to remember it",
                place.plain
            )),
            Offer::Offered {
                needs_unencrypted_consent,
            } => Ok(Held::new(
                myxterm_vault::Secret::from_slice(password.expose()),
                Some(user),
                place.host,
                &myxterm_vault::default_label(Some(user), place.host, place.port),
                needs_unencrypted_consent,
            )),
            Offer::NotOffered(why) => Err(why.to_string()),
        },
    ))
}

/// Signs in to `config` as `user` with `password`; see the module docs for what is released and stored when.
pub async fn sign_in<V: FtpVault + ?Sized>(
    config: &Config,
    user: &str,
    password: FtpPassword,
    prod: bool,
    vault: Arc<V>,
) -> Result<SignedIn, SignInError> {
    let encrypted = config.security.is_encrypted();
    let place = Place {
        host: &config.host,
        port: (config.port != myxterm_ftp::DEFAULT_PORT).then_some(config.port),
        encrypted,
        prod,
        plain: "plain FTP",
    };
    match password {
        FtpPassword::Stored {
            credential,
            confirmed,
        } => {
            let (rel, asked) = release(&vault, &credential, confirmed, &place).await?;
            let user = rel.username.clone().unwrap_or_else(|| user.to_string());
            let creds = Credentials::User {
                user: user.clone(),
                password: Password::from_slice(rel.secret.expose()),
                account: None,
            };
            drop(rel);
            match Session::connect(config, &creds).await {
                Ok(session) => {
                    if asked.is_some() {
                        let (v, id) = (vault.clone(), credential.clone());
                        blocking(move || v.accepted(&id)).await;
                    }
                    let again = !prod && !asked.is_some_and(|a| a.every_time);
                    Ok(SignedIn {
                        session,
                        credentials: again.then_some(creds),
                        stored: Some(credential),
                        user,
                        unencrypted_credential: !encrypted,
                        to_remember: ToRemember::nothing(),
                    })
                }
                Err(FtpError::LoginFailed(reply)) => {
                    // Never retried, by this connection or any other using the credential.
                    let (v, id) = (vault.clone(), credential.clone());
                    blocking(move || v.mark_rejected(&id)).await;
                    Err(SignInError::StoredRejected {
                        credential,
                        reason: reply.to_string(),
                    })
                }
                Err(e) => Err(SignInError::Ftp(e)),
            }
        }
        FtpPassword::Typed { password, remember } => {
            let to_remember = hold(&password, user, remember.as_ref(), &place);
            let creds = Credentials::User {
                user: user.to_string(),
                password: Password::from_slice(password.expose()),
                account: None,
            };
            drop(password);
            // A failed login drops `to_remember` (wiped) on return: nothing is stored.
            let session = Session::connect(config, &creds)
                .await
                .map_err(SignInError::Ftp)?;
            Ok(SignedIn {
                session,
                credentials: (!prod).then_some(creds),
                stored: None,
                user: user.to_string(),
                unencrypted_credential: false,
                to_remember,
            })
        }
    }
}

/// Signs in as `anonymous`: no user name or password of the user's is sent.
pub async fn sign_in_anonymous(config: &Config, prod: bool) -> Result<SignedIn, SignInError> {
    let creds = Credentials::Anonymous;
    Ok(SignedIn {
        session: Session::connect(config, &creds)
            .await
            .map_err(SignInError::Ftp)?,
        credentials: (!prod).then_some(creds),
        stored: None,
        user: "anonymous".into(),
        unencrypted_credential: false,
        to_remember: ToRemember::nothing(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftps_offers_remember_plain_ftp_needs_the_unencrypted_tick_and_never_on_prod() {
        let ftps = Config::new("ftp.lab.example", Security::ExplicitTls);
        let plain = Config::new("ftp.lab.example", Security::Unencrypted);
        assert_eq!(
            remember_offer(&ftps, true, false),
            Offer::Offered {
                needs_unencrypted_consent: false
            }
        );
        assert!(remember_offer(&ftps, true, true).is_offered());
        assert_eq!(
            remember_offer(&plain, true, false),
            Offer::Offered {
                needs_unencrypted_consent: true
            }
        );
        assert!(!remember_offer(&plain, true, true).is_offered(), "PROD");
        assert!(
            !remember_offer(&ftps, false, false).is_offered(),
            "no saved session"
        );
        const { assert!(!myxterm_vault::remember::DEFAULT_TICKED) };
    }
}
