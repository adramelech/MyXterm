//! S3 sign-in (PROTO-007): one cheap signed request, under the same rules for stored and remembered secrets as
//! [`crate::ftp_signin`]. The access key ID is the user name, the secret access key the password.
//!
//! - The certificate is checked before anything is signed, so an untrusted server learns neither the key ID nor a
//!   signature. The secret itself is never sent, with or without TLS; plain http still counts as an unencrypted
//!   channel, because the data, the key ID and a session token can be read on the way.
//! - S3 has no session: every request is signed with the key for as long as the connection is open. A credential that
//!   asks before each use is therefore asked for once per connection. Nothing connects again by itself.
//! - A session token belongs to temporary keys: it is typed, used and forgotten, never remembered.

use crate::Caps;
use crate::ftp_signin::{self, FtpPassword, FtpVault, Place, ToRemember};
use myxterm_s3::{BucketName, CertInfo, Client, Config, Credentials, Error, Prefix};
use myxterm_vault::Secret;
use std::sync::Arc;
use zeroize::Zeroizing;

/// An S3 sign-in for [`crate::Files::start_s3_sign_in`].
pub struct S3Login {
    pub config: Config,
    /// The access key ID (a stored credential's own user name wins).
    pub user: String,
    /// The secret access key.
    pub password: FtpPassword,
    /// For temporary keys. A key with one is never remembered.
    pub token: Option<Secret>,
    /// Needed for keys that may not list buckets.
    pub bucket: Option<BucketName>,
    /// Where to start in the bucket (the root without one).
    pub folder: Prefix,
    /// A PROD session: no any-host or unencrypted credential.
    pub prod: bool,
    /// The user agreed to `http://` for this server ([`myxterm_s3::UNENCRYPTED_WARNING`]). Without it such an endpoint
    /// ends in [`S3Stop::PlainHttp`] before anything is read from the vault or sent. Unused with TLS.
    pub plain_http_confirmed: bool,
    pub vault: Arc<dyn FtpVault>,
}

/// What the UI needs to know about an S3 connection that signed in ([`crate::Event::S3SignedIn`], before
/// [`crate::Event::Ready`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3SignedIn {
    pub caps: Caps,
    /// The access key ID.
    pub user: String,
    /// A stored key marked "may be sent unencrypted" is used over plain http: the identity strip says so.
    pub unencrypted_credential: bool,
    /// As [`crate::FtpSignedIn::remembered`].
    pub remembered: Option<Result<(String, String), String>>,
    /// The region requests are really signed for: the server may have named another one than the session has.
    /// [`crate::Event::S3Region`] tells it for other buckets.
    pub region: String,
}

/// Why an S3 connection didn't come up, or why it is over ([`crate::Event::S3Stopped`]). Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum S3Stop {
    /// The certificate is not trusted and not pinned. Nothing was signed or sent. `host` is the name it was checked
    /// against (with virtual-host addressing the bucket is part of it).
    Untrusted { host: String, info: Box<CertInfo> },
    /// Another certificate than the pinned one. Nothing was signed or sent.
    CertificateChanged {
        host: String,
        port: u16,
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    /// The endpoint is `http://` and nobody confirmed that ([`S3Login::plain_http_confirmed`]). Nothing was sent.
    PlainHttp,
    /// The server doesn't take the key. `stored`: the credential it was (marked rejected, not used again).
    Refused {
        reason: String,
        stored: Option<String>,
    },
    /// The stored credential may not be used here. Nothing was sent.
    Vault { reason: String },
    /// The key may not list the buckets: ask for the bucket's name. Some servers (Garage) say the same of a wrong
    /// secret, so the key may be what is wrong.
    BucketNeeded { reason: String },
    /// Anything else: no route, no such bucket, another region, a clock that is wrong.
    Failed { reason: String },
}

impl S3Stop {
    fn from_error(e: Error) -> S3Stop {
        match e {
            Error::UntrustedCertificate { host, info } => S3Stop::Untrusted { host, info },
            Error::CertificateChanged {
                host,
                port,
                pinned,
                presented,
            } => S3Stop::CertificateChanged {
                host,
                port,
                pinned,
                presented,
            },
            // A wrong region is told with this code too; the key is fine then.
            Error::SignInRejected(t) if t.code != "AuthorizationHeaderMalformed" => {
                S3Stop::Refused {
                    reason: t.to_string(),
                    stored: None,
                }
            }
            e => S3Stop::Failed {
                reason: e.to_string(),
            },
        }
    }

    /// Whether the error is the end of a connection that worked until now. A wrong signature isn't: the key was right
    /// before, so something on the way changed this one request.
    pub(crate) fn ends_a_session(e: &Error) -> Option<S3Stop> {
        const DEAD: [&str; 4] = [
            "InvalidAccessKeyId",
            "ExpiredToken",
            "InvalidToken",
            "TokenRefreshRequired",
        ];
        match e {
            Error::UntrustedCertificate { host, info } => Some(S3Stop::Untrusted {
                host: host.clone(),
                info: info.clone(),
            }),
            Error::CertificateChanged {
                host,
                port,
                pinned,
                presented,
            } => Some(S3Stop::CertificateChanged {
                host: host.clone(),
                port: *port,
                pinned: *pinned,
                presented: presented.clone(),
            }),
            Error::SignInRejected(t) if DEAD.contains(&t.code.as_str()) => Some(S3Stop::Refused {
                reason: t.to_string(),
                stored: None,
            }),
            _ => None,
        }
    }

    /// One sentence for a status line.
    pub fn reason(&self) -> String {
        match self {
            S3Stop::Untrusted { host, info } => {
                format!("the certificate of {host} is not trusted: {}", info.error)
            }
            S3Stop::CertificateChanged { host, .. } => {
                format!("the certificate of {host} changed since it was trusted")
            }
            S3Stop::Refused { reason, .. } => {
                format!("the server didn't accept the access key: {reason}")
            }
            S3Stop::PlainHttp => {
                "the connection wouldn't be encrypted (http), and that wasn't confirmed; nothing was sent"
                    .into()
            }
            S3Stop::BucketNeeded { reason } => format!(
                "this access key may not list the buckets, or it is wrong (some servers don't tell which); enter the bucket's name, or check the key ({reason})"
            ),
            S3Stop::Vault { reason } | S3Stop::Failed { reason } => reason.clone(),
        }
    }
}

/// A key that works.
pub(crate) struct SignedIn {
    pub client: Client,
    pub user: String,
    pub stored: Option<String>,
    pub unencrypted_credential: bool,
    pub to_remember: ToRemember,
}

fn failed(reason: impl Into<String>) -> S3Stop {
    S3Stop::Failed {
        reason: reason.into(),
    }
}

/// Marks a stored key the server refused, so that nothing uses it again until it is changed.
pub(crate) async fn reject(vault: &Arc<dyn FtpVault>, stop: &S3Stop) {
    if let S3Stop::Refused {
        stored: Some(id), ..
    } = stop
    {
        let (v, id) = (vault.clone(), id.clone());
        ftp_signin::blocking(move || v.mark_rejected(&id)).await;
    }
}

pub(crate) async fn sign_in(login: &mut S3Login) -> Result<SignedIn, S3Stop> {
    let encrypted = login.config.endpoint.is_encrypted();
    if !encrypted && !login.plain_http_confirmed {
        return Err(S3Stop::PlainHttp);
    }
    let (host, port) = login.config.endpoint.host_port();
    let place = Place {
        host: &host,
        port: (port != if encrypted { 443 } else { 80 }).then_some(port),
        encrypted,
        prod: login.prod,
        plain: "plain http",
    };
    let mut user = login.user.clone();
    let mut to_remember = ToRemember::nothing();
    let mut stored = None;
    let mut asked = false;
    let released;
    let secret = match &login.password {
        FtpPassword::Stored {
            credential,
            confirmed,
        } => {
            let (rel, asks) = ftp_signin::release(&login.vault, credential, *confirmed, &place)
                .await
                .map_err(|e| S3Stop::Vault {
                    reason: match e {
                        ftp_signin::SignInError::Vault(e) => e.to_string(),
                        e => e.to_string(),
                    },
                })?;
            if let Some(name) = &rel.username {
                user.clone_from(name);
            }
            asked = asks.is_some();
            stored = Some(credential.clone());
            released = rel;
            &released.secret
        }
        FtpPassword::Typed { password, remember } => {
            if login.token.is_none() {
                to_remember = ftp_signin::hold(password, &user, remember.as_ref(), &place);
            } else if remember.is_some() {
                to_remember =
                    ToRemember::refused("temporary keys (with a session token) aren't remembered");
            }
            password
        }
    };
    let text = |s: &Secret, what: &str| match std::str::from_utf8(s.expose()) {
        Ok(t) => Ok(Zeroizing::new(t.to_string())),
        Err(_) => Err(failed(format!("the {what} isn't valid"))),
    };
    let token = (login.token.as_ref()).map(|t| text(t, "session token"));
    let credentials = Credentials::new(
        Zeroizing::new(user.clone()),
        text(secret, "secret access key")?,
        token.transpose()?,
    )
    .map_err(|e| failed(e.to_string()))?;
    let client = Client::new(login.config.clone(), credentials).map_err(S3Stop::from_error)?;
    let answer = match &login.bucket {
        // What the first listing needs; a HEAD would answer without a reason.
        Some(b) => client.folder_content(b, &login.folder).await.map(|_| ()),
        None => client.list_buckets().await.map(|_| ()),
    };
    match answer {
        Ok(()) => {}
        Err(e @ (Error::AccessDenied(_) | Error::Unsupported(_))) if login.bucket.is_none() => {
            return Err(S3Stop::BucketNeeded {
                reason: e.to_string(),
            });
        }
        Err(e) => {
            let mut stop = S3Stop::from_error(e);
            if let S3Stop::Refused { stored: which, .. } = &mut stop {
                *which = stored;
            }
            reject(&login.vault, &stop).await;
            return Err(stop);
        }
    }
    if asked && let Some(id) = stored.clone() {
        let v = login.vault.clone();
        ftp_signin::blocking(move || v.accepted(&id)).await;
    }
    Ok(SignedIn {
        client,
        user,
        unencrypted_credential: stored.is_some() && !encrypted,
        stored,
        to_remember,
    })
}
