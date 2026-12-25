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
//! - The keychain is read and written on the blocking pool, never on the caller's (UI) thread.

use myxterm_ftp::{Config, Credentials, Error as FtpError, Password, Security, Session};
use myxterm_vault::remember::{Channel, Held, Offer};
use myxterm_vault::{CredentialStore, Destination, Release, SecretStore};
use std::sync::{Arc, Mutex};

/// The credential store as FTP sign-in uses it. Implemented for a locked [`CredentialStore`]; the app adds its
/// process-wide rejected marks.
pub trait FtpVault: Send + Sync + 'static {
    fn release_to(&self, id: &str, to: &Destination<'_>) -> Result<Release, myxterm_vault::Error>;
    fn mark_rejected(&self, id: &str);
    fn remember(&self, held: Held) -> Result<(String, String), myxterm_vault::Error>;
}

impl<S: SecretStore + 'static> FtpVault for Mutex<CredentialStore<S>> {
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
    /// The saved session's credential.
    Stored { credential: String },
}

/// A successful sign-in.
pub struct SignedIn {
    pub session: Session,
    /// What it signed in with, for one more login after the connection broke. `None` on PROD: nothing signs in again
    /// there without the user.
    pub credentials: Option<Credentials>,
    /// The login name the server got (a stored credential's own name wins over the session's).
    pub user: String,
    /// The password went over plain FTP from a stored credential marked "may be sent unencrypted": the identity
    /// strip says so.
    pub unencrypted_credential: bool,
    /// "Remember" outcome, when it was ticked: the new credential (id, label) to assign to the saved session, or
    /// why nothing was stored (shown in the pane; never retried).
    pub remembered: Option<Result<(String, String), String>>,
}

impl std::fmt::Debug for SignedIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignedIn")
            .field("unencrypted_credential", &self.unencrypted_credential)
            .field("remembered", &self.remembered)
            .finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub enum SignInError {
    /// The stored credential can't be used here (scope, rejected mark, unencrypted flag, PROD, keychain error).
    /// Nothing was sent; ask for the password.
    Vault(myxterm_vault::Error),
    /// The server refused the stored password. It is marked rejected and won't be sent again until it is rotated.
    StoredRejected { credential: String, reason: String },
    /// Connecting or the login failed (a typed password: nothing was stored).
    Ftp(FtpError),
}

impl std::fmt::Display for SignInError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SignInError::Vault(e) => write!(f, "the saved credential can't be used: {e}"),
            SignInError::StoredRejected { reason, .. } => write!(
                f,
                "the server rejected the saved password ({reason}); it won't be sent again until you update it in Credentials"
            ),
            SignInError::Ftp(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SignInError {}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(rt) => match rt.spawn_blocking(f).await {
            Ok(v) => v,
            Err(e) => std::panic::resume_unwind(e.into_panic()),
        },
        Err(_) => f(),
    }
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
    match password {
        FtpPassword::Stored { credential } => {
            let (v, id, host) = (vault.clone(), credential.clone(), config.host.clone());
            let rel = blocking(move || {
                v.release_to(
                    &id,
                    &Destination {
                        host: &host,
                        encrypted,
                        prod,
                        exact_scope: false,
                        confirmed: false,
                    },
                )
            })
            .await
            .map_err(SignInError::Vault)?;
            let user = rel.username.clone().unwrap_or_else(|| user.to_string());
            let creds = Credentials::User {
                user: user.clone(),
                password: Password::from_slice(rel.secret.expose()),
                account: None,
            };
            drop(rel);
            match Session::connect(config, &creds).await {
                Ok(session) => Ok(SignedIn {
                    session,
                    credentials: (!prod).then_some(creds),
                    user,
                    unencrypted_credential: !encrypted,
                    remembered: None,
                }),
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
            // Held only if the box was ticked where it was offered (plain FTP: with the explicit unencrypted tick).
            let offered = remember_offer(config, remember.is_some(), prod);
            let mut refused = None;
            let held = match (&remember, offered) {
                (
                    Some(r),
                    Offer::Offered {
                        needs_unencrypted_consent,
                    },
                ) => {
                    if needs_unencrypted_consent && !r.allow_unencrypted {
                        refused = Some(
                            "plain FTP: tick \u{201c}May be sent unencrypted\u{201d} to remember it"
                                .to_string(),
                        );
                        None
                    } else {
                        Some(Held::new(
                            myxterm_vault::Secret::from_slice(password.expose()),
                            Some(user),
                            &config.host,
                            &myxterm_vault::default_label(
                                Some(user),
                                &config.host,
                                (config.port != myxterm_ftp::DEFAULT_PORT).then_some(config.port),
                            ),
                            needs_unencrypted_consent,
                        ))
                    }
                }
                (Some(_), Offer::NotOffered(why)) => {
                    refused = Some(why.to_string());
                    None
                }
                (None, _) => None,
            };
            let creds = Credentials::User {
                user: user.to_string(),
                password: Password::from_slice(password.expose()),
                account: None,
            };
            drop(password);
            // A failed login drops `held` (wiped) on return: nothing is stored.
            let session = Session::connect(config, &creds)
                .await
                .map_err(SignInError::Ftp)?;
            let remembered = match held {
                Some(h) => {
                    let v = vault.clone();
                    Some(blocking(move || v.remember(h).map_err(|e| e.to_string())).await)
                }
                None => refused.map(Err),
            };
            Ok(SignedIn {
                session,
                credentials: (!prod).then_some(creds),
                user: user.to_string(),
                unencrypted_credential: false,
                remembered,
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
        user: "anonymous".into(),
        unencrypted_credential: false,
        remembered: None,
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
