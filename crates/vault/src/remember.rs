//! "Remember this password" for every protocol (VAULT_R1 §5): when the checkbox is offered, and how a typed secret
//! is held until the sign-in outcome is known.
//!
//! The rules, the same for SSH, FTP/FTPS, RDP and whatever comes next:
//! - The checkbox is real and **never ticked by default** ([`DEFAULT_TICKED`]), PROD included.
//! - It is offered only for a **saved session** (the new credential is assigned to it in one write of the sessions
//!   file, which never holds a secret).
//! - The typed secret is held in one [`Held`] during the attempt and stored only after the protocol reported a
//!   successful sign-in with it. Dropping the [`Held`] (failure, cancel, card change, timeout) wipes it.
//! - The new credential is scoped to **exactly that host** ([`crate::CredentialStore::remember`]); never any-host.
//!   A VNC password is scoped to exactly one VNC identity instead (server plus SSH tunnel, [`Held::new_identity`],
//!   [`crate::CredentialStore::remember_identity`]).
//! - Over an unencrypted channel (plain FTP) it is offered only together with the explicit per-credential choice
//!   "may be sent unencrypted", and never for a PROD session.
//! - Telnet and serial consoles have no sign-in card (the password is typed into the remote's own text), and the
//!   system VNC viewer can't be handed a password safely (not via its URL or argv): no checkbox there.
//!
//! "Update the saved password" (the password was changed on the server): when a session's **own** stored password
//! was refused by the server, the next password card offers to replace it instead of remembering a new one:
//! - ticked by default ([`update_ticked`]), except on PROD, where nothing is written without the user's own tick;
//! - the typed secret is held in one [`HeldUpdate`] and written only after a successful sign-in with it, into the
//!   **same** credential ([`replace_password`]: same id, so every session using it gets the new password); its
//!   rejected mark goes with the old secret. A failed sign-in stores nothing. No credential is ever created here,
//!   so there is never a duplicate;
//! - only a keychain-stored login password is replaced: a key passphrase or a password-manager source is refused.

use crate::credentials::{CredentialStore, Kind, Remember, RememberIdentity, ScopeKind};
use crate::{Error, Result, Secret, SecretStore};

/// The checkbox starts unticked, on every protocol and environment (PROD included).
pub const DEFAULT_TICKED: bool = false;

/// Whether "Update the saved password" starts ticked: yes after the server refused the saved password, except on a
/// PROD session (nothing is written there without the user's own tick).
pub fn update_ticked(prod: bool) -> bool {
    !prod
}

/// The card's line when the saved password was refused: plain words, and the login it was for.
pub fn refused_text(user: &str) -> String {
    let user: String = user.trim().chars().filter(|c| !c.is_control()).collect();
    if user.is_empty() {
        "The saved password was refused. Type the new password.".to_string()
    } else {
        format!("The saved password for {user} was refused. Type the new password.")
    }
}

/// "used by 3 sessions", for a credential shared by several saved sessions (`None` for one or none).
pub fn shared_text(sessions: usize) -> Option<String> {
    (sessions > 1).then(|| format!("used by {sessions} sessions"))
}

/// Replaces the secret of the keychain-stored login password `id` in place and returns its label. The id stays the
/// same, so every session that uses it signs in with the new password; the rejected mark goes with the old secret.
/// Refused (nothing written) for an unknown id, a key passphrase, a secret that lives in a password manager, and a
/// VNC credential ([`Error::IdentityOnly`]).
pub fn replace_password<S: SecretStore>(
    store: &mut CredentialStore<S>,
    id: &str,
    secret: &Secret,
) -> Result<String> {
    let row = store
        .get(id)
        .ok_or_else(|| Error::NotFound(id.to_string()))?;
    if row.kind != Kind::Password {
        return Err(Error::Invalid(
            "this credential is a key passphrase, not a login password".into(),
        ));
    }
    if let Some(p) = row.provider {
        return Err(Error::Invalid(format!(
            "this password lives in {}; change it there",
            p.name()
        )));
    }
    let label = row.label.clone();
    // A VNC credential is never overwritten with another protocol's password (the keychain record decides).
    if store.details(id)?.scope_kind == ScopeKind::Identity {
        return Err(Error::IdentityOnly { id: id.to_string() });
    }
    // `rotate` also refuses a keychain record whose secret lives in a password manager.
    store.rotate(id, secret)?;
    Ok(label)
}

/// "Update the saved password" for a VNC credential: replaces the secret of `id` in place only when it is the VNC
/// credential of exactly `identity` ([`CredentialStore::rotate_identity`], the byte-exact comparison of
/// [`CredentialStore::release_identity`]), and returns its label. `encrypted` and `prod`: the channel it was typed
/// for; the vault refuses to write a password there that it wouldn't release there. Never writes into a host
/// credential, never into another server's or route's VNC credential.
pub fn replace_identity_password<S: SecretStore>(
    store: &mut CredentialStore<S>,
    id: &str,
    identity: &str,
    secret: &Secret,
    encrypted: bool,
    prod: bool,
) -> Result<String> {
    let label = store
        .get(id)
        .map(|r| r.label.clone())
        .ok_or_else(|| Error::NotFound(id.to_string()))?;
    store.rotate_identity(id, identity, secret, encrypted, prod)?;
    Ok(label)
}

/// A typed secret held for "Update the saved password" until the sign-in outcome is known. Zeroized on drop; no
/// `Clone`, `Debug` shows no secret.
pub struct HeldUpdate {
    id: String,
    label: String,
    secret: Secret,
    /// The VNC identity and channel (encrypted, PROD) it was typed for ([`HeldUpdate::new_identity`]); `None` for a
    /// host credential.
    identity: Option<(String, bool, bool)>,
}

impl std::fmt::Debug for HeldUpdate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("HeldUpdate");
        d.field("id", &self.id).field("label", &self.label);
        if self.identity.is_some() {
            d.field("identity", &"<identity>");
        }
        d.finish_non_exhaustive()
    }
}

impl HeldUpdate {
    /// Holds `secret`, typed as the new password of credential `id` (shown as `label`).
    pub fn new(id: &str, label: &str, secret: Secret) -> HeldUpdate {
        HeldUpdate {
            id: id.to_string(),
            label: label.to_string(),
            secret,
            identity: None,
        }
    }

    /// Holds `secret`, typed on the VNC sign-in card for `identity` as the new password of VNC credential `id`, on a
    /// channel that is `encrypted` (or not) for a `prod` session (or not). Stored with [`replace_identity_password`]:
    /// only into the VNC credential of exactly that identity, and only where the vault would release it.
    pub fn new_identity(
        id: &str,
        label: &str,
        identity: &str,
        secret: Secret,
        encrypted: bool,
        prod: bool,
    ) -> HeldUpdate {
        HeldUpdate {
            identity: Some((identity.to_string(), encrypted, prod)),
            ..HeldUpdate::new(id, label, secret)
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// The sign-in succeeded: the held secret replaces the credential's secret in place ([`replace_password`], or
    /// [`replace_identity_password`] for a VNC credential). Returns (id, label). Consumes (and wipes) the held copy
    /// either way; a failure is never retried.
    pub fn store<S: SecretStore>(self, store: &mut CredentialStore<S>) -> Result<(String, String)> {
        let label = match &self.identity {
            Some((identity, encrypted, prod)) => replace_identity_password(
                store,
                &self.id,
                identity,
                &self.secret,
                *encrypted,
                *prod,
            )?,
            None => replace_password(store, &self.id, &self.secret)?,
        };
        Ok((self.id.clone(), label))
    }
}

/// The pane message after an "Update the saved password" write: (text, is an error).
pub fn update_notice(
    saved: &std::result::Result<(String, String), String>,
    store_name: &str,
) -> (String, bool) {
    match saved {
        Ok((_, label)) => (
            format!("Saved password updated (\u{201c}{label}\u{201d}, {store_name})."),
            false,
        ),
        Err(e) => {
            let reason = e.trim().trim_end_matches('.');
            let reason = if reason.is_empty() {
                "unknown error"
            } else {
                reason
            };
            (
                format!(
                    "Couldn't update the saved password: {reason}. You're signed in anyway; the old one is still stored."
                ),
                true,
            )
        }
    }
}

/// What protects the channel a typed secret was sent over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Encrypted and the server authenticated: SSH (host key verified), FTPS with a verified or pinned certificate,
    /// RDP with NLA after the certificate check.
    Authenticated,
    /// TLS whose certificate was not verified or pinned: nothing is remembered.
    Unverified,
    /// Plain FTP: only with the explicit "may be sent unencrypted" choice, never for PROD.
    Unencrypted,
    /// Telnet and serial consoles: the password is answered to the remote's own text; there is no sign-in card.
    RemoteText,
    /// A launch path that can't take a password safely (the system VNC viewer: URL or argv only).
    NoSafePath,
}

/// Whether the sign-in card offers "Remember this password".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// Show the checkbox (unticked). `needs_unencrypted_consent`: also show "may be sent unencrypted", which must be
    /// ticked by the user for anything to be stored.
    Offered { needs_unencrypted_consent: bool },
    /// No checkbox; the reason is MyXterm's own text for the card or the session editor.
    NotOffered(&'static str),
}

impl Offer {
    pub fn is_offered(&self) -> bool {
        matches!(self, Offer::Offered { .. })
    }
}

/// When a sign-in card offers the checkbox.
pub fn offer(channel: Channel, saved_session: bool, prod: bool) -> Offer {
    match channel {
        Channel::RemoteText => Offer::NotOffered(
            "This protocol has no sign-in card: the password is typed into the remote's own prompt. Add a \
             credential for this host with \u{201c}May be sent unencrypted\u{201d} and use Send saved password.",
        ),
        Channel::NoSafePath => Offer::NotOffered(
            "The system viewer can't be given a password safely (only through its URL or command line), so \
             MyXterm doesn't remember one. The viewer asks for it.",
        ),
        Channel::Unverified => Offer::NotOffered(
            "The server's certificate wasn't verified, so the password isn't remembered.",
        ),
        _ if !saved_session => {
            Offer::NotOffered("Save this connection as a session to remember its password.")
        }
        Channel::Unencrypted if prod => {
            Offer::NotOffered("PROD: passwords are never remembered for an unencrypted connection.")
        }
        Channel::Unencrypted => Offer::Offered {
            needs_unencrypted_consent: true,
        },
        Channel::Authenticated => Offer::Offered {
            needs_unencrypted_consent: false,
        },
    }
}

/// A typed secret held for "Remember this password" until the sign-in outcome is known. Zeroized on drop; no
/// `Clone`, `Debug` shows no secret (and, for a VNC identity, `<identity>` instead of its hosts).
pub struct Held {
    secret: Secret,
    username: Option<String>,
    /// The host, or for [`Held::new_identity`] the VNC identity.
    host: String,
    label: String,
    allow_unencrypted: bool,
    identity: bool,
}

impl std::fmt::Debug for Held {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut d = f.debug_struct("Held");
        if self.identity {
            d.field("identity", &"<identity>");
        } else {
            d.field("host", &self.host);
        }
        d.field("label", &self.label).finish_non_exhaustive()
    }
}

impl Held {
    /// Holds `secret` (typed for `username`@`host`) under the credential label `label`. `allow_unencrypted` is the
    /// user's explicit "may be sent unencrypted" tick (plain FTP), false everywhere else.
    pub fn new(
        secret: Secret,
        username: Option<&str>,
        host: &str,
        label: &str,
        allow_unencrypted: bool,
    ) -> Held {
        Held {
            secret,
            username: username.map(str::to_string),
            host: host.to_string(),
            label: label.to_string(),
            allow_unencrypted,
            identity: false,
        }
    }

    /// Holds `secret`, typed on the VNC sign-in card for `identity` ([`crate::vnc_identity`]: the server plus the SSH
    /// tunnel, if any). `allow_unencrypted` is the user's explicit tick next to the DES warning. Stored with
    /// [`crate::CredentialStore::remember_identity`].
    pub fn new_identity(
        secret: Secret,
        username: Option<&str>,
        identity: &str,
        label: &str,
        allow_unencrypted: bool,
    ) -> Held {
        Held {
            identity: true,
            ..Held::new(secret, username, identity, label, allow_unencrypted)
        }
    }

    /// Whether this holds a VNC password ([`Held::new_identity`]).
    pub fn is_identity(&self) -> bool {
        self.identity
    }

    /// The host the password was typed for; empty for a VNC password (its identity is never handed out).
    pub fn host(&self) -> &str {
        if self.identity { "" } else { &self.host }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    /// The sign-in succeeded: store the held secret as a new credential scoped to exactly its host. Returns the new
    /// credential's (id, label). Consumes (and wipes) the held copy either way; a failure is never retried.
    pub fn store<S: SecretStore>(self, store: &mut CredentialStore<S>) -> Result<(String, String)> {
        let id = if self.identity {
            store.remember_identity(
                &RememberIdentity {
                    label: &self.label,
                    username: self.username.as_deref(),
                    identity: &self.host,
                    allow_unencrypted: self.allow_unencrypted,
                },
                &self.secret,
            )?
        } else {
            store.remember(
                &Remember {
                    label: &self.label,
                    username: self.username.as_deref(),
                    host: &self.host,
                    allow_unencrypted: self.allow_unencrypted,
                },
                &self.secret,
            )?
        };
        let label = store
            .get(&id)
            .map(|e| e.label.clone())
            .unwrap_or(self.label.clone());
        Ok((id, label))
    }
}

/// The pane message after a "Remember" write: (text, is an error). `store_name` is the OS store ("macOS Keychain").
pub fn notice(
    saved: &std::result::Result<(String, String), String>,
    store_name: &str,
) -> (String, bool) {
    match saved {
        Ok((_, label)) => (
            format!("Password saved as credential \u{201c}{label}\u{201d} in the {store_name}."),
            false,
        ),
        Err(e) => {
            let reason = e.trim().trim_end_matches('.');
            let reason = if reason.is_empty() {
                "unknown error"
            } else {
                reason
            };
            (
                format!(
                    "Couldn't save the password: {reason}. You're signed in anyway; nothing was stored."
                ),
                true,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Destination, Error, MemoryStore};

    fn tmp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "myxterm-vault-remember-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("credentials.toml")
    }

    #[test]
    fn never_ticked_by_default_and_offered_only_where_it_is_safe() {
        const { assert!(!DEFAULT_TICKED) };
        assert_eq!(
            offer(Channel::Authenticated, true, false),
            Offer::Offered {
                needs_unencrypted_consent: false
            }
        );
        // PROD: still offered on an authenticated channel (unticked), never for plain FTP.
        assert!(offer(Channel::Authenticated, true, true).is_offered());
        assert_eq!(
            offer(Channel::Unencrypted, true, false),
            Offer::Offered {
                needs_unencrypted_consent: true
            }
        );
        assert!(!offer(Channel::Unencrypted, true, true).is_offered());
        // A quick connection without a saved session, an unverified certificate, Telnet/serial and the VNC viewer.
        for (ch, saved) in [
            (Channel::Authenticated, false),
            (Channel::Unencrypted, false),
            (Channel::Unverified, true),
            (Channel::RemoteText, true),
            (Channel::NoSafePath, true),
        ] {
            assert!(!offer(ch, saved, false).is_offered(), "{ch:?} {saved}");
        }
    }

    #[test]
    fn held_secret_is_stored_scoped_to_exactly_its_host() {
        let p = tmp("scope");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let held = Held::new(
            Secret::from_slice(b"typed-pw-1"),
            Some("ops"),
            "db1.lab.example",
            "ops@db1.lab.example",
            false,
        );
        assert!(!format!("{held:?}").contains("typed-pw"));
        let (id, label) = held.store(&mut s).expect("store");
        assert_eq!(label, "ops@db1.lab.example");
        let c = s.details(&id).expect("details");
        assert_eq!(c.hosts, vec!["db1.lab.example"]);
        assert_eq!(c.username.as_deref(), Some("ops"));
        assert!(!c.allow_unencrypted);
        assert!(s.allows_host(&id, "db1.lab.example").expect("own host"));
        for other in ["db2.lab.example", "lab.example", "x.db1.lab.example", ""] {
            assert!(!s.allows_host(&id, other).expect("scope"), "{other}");
        }
        // The secret never goes into the index file. (The label is display text, `user@host` by default as agreed in
        // VAULT_R1 §5; the authoritative scope stays in the keychain record.)
        let text = std::fs::read_to_string(&p).expect("index");
        assert!(!text.contains("typed-pw-1"));
        assert!(!text.contains("hosts") && !text.contains("username"));
    }

    #[test]
    fn a_wildcard_or_empty_host_is_never_a_remembered_scope() {
        let p = tmp("wild");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        for host in ["*", "db*.lab", "", "  ", "a b", "x/y"] {
            let held = Held::new(Secret::from_slice(b"pw"), Some("u"), host, "u@x", false);
            assert!(
                matches!(held.store(&mut s), Err(Error::Invalid(_))),
                "{host:?}"
            );
        }
        assert!(s.list().is_empty() && s.secrets().is_empty());
    }

    /// A VNC password is held with its identity and stored as an identity credential, released only to that identity.
    #[test]
    fn a_held_vnc_password_is_stored_scoped_to_exactly_its_identity() {
        let p = tmp("vnc");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = crate::vnc_identity("desk.example", 5900, Some(("bastion.example", 22)))
            .expect("identity");
        let held = Held::new_identity(
            Secret::from_slice(b"vnc-pw-1"),
            None,
            &ident,
            "VNC Desk",
            false,
        );
        assert!(held.is_identity());
        assert_eq!(held.host(), "", "the identity isn't handed out");
        let shown = format!("{held:?}");
        assert!(!shown.contains("desk.example") && !shown.contains("vnc-pw"));
        let (id, label) = held.store(&mut s).expect("store");
        assert_eq!(label, "VNC Desk");
        let c = s.details(&id).expect("details");
        assert_eq!(c.scope_kind, crate::ScopeKind::Identity);
        assert_eq!(c.identity(), Some(ident.as_str()));
        assert!(!s.allows_host(&id, "desk.example").expect("scope"));
        let to = crate::IdentityDestination {
            identity: &ident,
            encrypted: true,
            prod: false,
        };
        assert_eq!(
            s.release_identity(&id, &to)
                .expect("release")
                .secret
                .expose(),
            b"vnc-pw-1"
        );
        // An identity that doesn't fit the grammar stores nothing, and the host form never takes one.
        let bad = Held::new_identity(Secret::from_slice(b"pw"), None, "vnc/Desk:5900", "x", false);
        assert!(matches!(bad.store(&mut s), Err(Error::Invalid(_))));
        let as_host = Held::new(Secret::from_slice(b"pw"), None, &ident, "x", false);
        assert!(matches!(as_host.store(&mut s), Err(Error::Invalid(_))));
        assert_eq!(s.list().len(), 1);
    }

    /// Review B1: "Update the saved password" from a host protocol never writes into a VNC credential; it keeps its
    /// secret.
    #[test]
    fn an_update_never_writes_a_host_password_into_a_vnc_credential() {
        let p = tmp("vnc-update");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = crate::vnc_identity("desk.example", 5900, None).expect("identity");
        let id = Held::new_identity(
            Secret::from_slice(b"vnc-pw"),
            None,
            &ident,
            "VNC Desk",
            false,
        )
        .store(&mut s)
        .expect("store")
        .0;
        s.mark_rejected(&id);
        let e = HeldUpdate::new(&id, "VNC Desk", Secret::from_slice(b"ssh-pw"))
            .store(&mut s)
            .expect_err("HeldUpdate");
        assert!(matches!(e, Error::IdentityOnly { .. }), "{e}");
        let e = replace_password(&mut s, &id, &Secret::from_slice(b"rdp-pw")).expect_err("replace");
        assert!(matches!(e, Error::IdentityOnly { .. }), "{e}");
        assert!(s.is_rejected(&id), "the mark stays with the old secret");
        s.confirm(&id);
        let to = crate::IdentityDestination {
            identity: &ident,
            encrypted: true,
            prod: false,
        };
        assert_eq!(
            s.release_identity(&id, &to)
                .expect("release")
                .secret
                .expose(),
            b"vnc-pw"
        );
    }

    #[test]
    fn unencrypted_and_prod_release_rules() {
        let p = tmp("unenc");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ftp = Held::new(
            Secret::from_slice(b"ftp-pw"),
            Some("u"),
            "ftp.lab",
            "u@ftp.lab",
            true,
        )
        .store(&mut s)
        .expect("store")
        .0;
        let ssh = Held::new(
            Secret::from_slice(b"ssh-pw"),
            Some("u"),
            "ftp.lab",
            "u@ftp.lab",
            false,
        )
        .store(&mut s)
        .expect("store")
        .0;
        let plain = |prod| Destination {
            host: "ftp.lab",
            encrypted: false,
            prod,
            exact_scope: false,
        };
        assert_eq!(
            s.release_to(&ftp, &plain(false))
                .expect("flagged")
                .secret
                .expose(),
            b"ftp-pw"
        );
        assert!(matches!(
            s.release_to(&ssh, &plain(false)),
            Err(Error::Unencrypted { prod: false, .. })
        ));
        assert!(matches!(
            s.release_to(&ftp, &plain(true)),
            Err(Error::Unencrypted { prod: true, .. })
        ));
        assert!(matches!(
            s.release_to(
                &ftp,
                &Destination {
                    host: "other.lab",
                    encrypted: false,
                    prod: false,
                    exact_scope: false,
                }
            ),
            Err(Error::HostNotAllowed { .. })
        ));
        // The flag survives a reload (keychain record, v3) and shows in the index as a hint.
        let s2 = CredentialStore::load(&p, s.secrets()).expect("reload");
        assert!(s2.get(&ftp).expect("row").unencrypted);
        assert!(!s2.get(&ssh).expect("row").unencrypted);
        assert!(s2.details(&ftp).expect("details").allow_unencrypted);

        // An any-host credential: fine for an encrypted non-PROD session, never for PROD.
        let any = s
            .add(
                crate::Credential::new("any", crate::Kind::Password),
                &Secret::from_slice(b"any-pw"),
            )
            .expect("add");
        assert!(s.release_for_host(&any, "prod-db1").is_ok());
        assert!(matches!(
            s.release_to(
                &any,
                &Destination {
                    host: "prod-db1",
                    encrypted: true,
                    prod: true,
                    exact_scope: false,
                }
            ),
            Err(Error::AnyHostToProd(_))
        ));
        // A scoped one is released to PROD over an encrypted channel.
        assert!(
            s.release_to(
                &ssh,
                &Destination {
                    host: "ftp.lab",
                    encrypted: true,
                    prod: true,
                    exact_scope: false,
                }
            )
            .is_ok()
        );
        // "May be sent unencrypted" needs an explicit host.
        let mut c = crate::Credential::new("x", crate::Kind::Password);
        c.allow_unencrypted = true;
        assert!(matches!(
            s.add(c, &Secret::from_slice(b"x")),
            Err(Error::Invalid(_))
        ));
    }

    #[test]
    fn a_tampered_flag_in_the_index_releases_nothing() {
        let p = tmp("tamper");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let id = Held::new(Secret::from_slice(b"pw"), Some("u"), "h1", "u@h1", false)
            .store(&mut s)
            .expect("store")
            .0;
        let text = std::fs::read_to_string(&p).expect("read");
        let forged = text.replace(
            &format!("id = \"{id}\""),
            &format!("id = \"{id}\"\nunencrypted = true"),
        );
        assert_ne!(forged, text);
        std::fs::write(&p, forged).expect("write");
        let s2 = CredentialStore::load(&p, &store).expect("reload");
        assert!(matches!(
            s2.release_to(
                &id,
                &Destination {
                    host: "h1",
                    encrypted: false,
                    prod: false,
                    exact_scope: false,
                }
            ),
            Err(Error::Inconsistent(_))
        ));
    }

    #[test]
    fn malformed_v3_flags_are_errors_never_a_release() {
        let p = tmp("v3");
        let store = MemoryStore::new();
        let mut s = CredentialStore::load(&p, &store).expect("load");
        let id = Held::new(Secret::from_slice(b"pw"), Some("u"), "h1", "u@h1", true)
            .store(&mut s)
            .expect("store");
        let id = id.0;
        let good = store.get(&id).expect("get").expect("some");
        assert_eq!(&good.expose()[..4], b"MXK\x03");
        let plain = Destination {
            host: "h1",
            encrypted: false,
            prod: false,
            exact_scope: false,
        };
        assert!(s.release_to(&id, &plain).is_ok());
        // The flags byte sits right before the 4-byte secret length and the 2-byte secret.
        let flags_at = good.len() - 4 - 2 - 1;
        assert_eq!(good.expose()[flags_at], 0x01);
        for bad in [0x00u8, 0x02, 0x81] {
            let mut b = good.expose().to_vec();
            b[flags_at] = bad;
            store.set(&id, &Secret::new(b)).expect("set");
            assert!(
                matches!(s.release_to(&id, &plain), Err(Error::Backend(_))),
                "flags {bad:#x}"
            );
        }
        // Rewriting v3 as v2 (flag dropped) disagrees with the index hint: nothing is released.
        let mut v2 = good.expose().to_vec();
        v2[3] = 0x02;
        v2.remove(flags_at);
        store.set(&id, &Secret::new(v2)).expect("set");
        assert!(matches!(
            s.release_to(
                &id,
                &Destination {
                    host: "h1",
                    encrypted: true,
                    prod: false,
                    exact_scope: false,
                }
            ),
            Err(Error::Inconsistent(_))
        ));
    }

    #[test]
    fn wildcard_scopes_are_any_host_for_prod_and_never_exact() {
        let p = tmp("wild-prod");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let mut add = |hosts: &[&str]| {
            let mut c = crate::Credential::new("c", crate::Kind::Password);
            c.hosts = hosts.iter().map(|h| h.to_string()).collect();
            s.add(c, &Secret::from_slice(b"pw")).expect("add")
        };
        let star = add(&["*"]);
        let domain = add(&["*.lab"]);
        let exact = add(&["db1.lab"]);
        let to = |prod, exact_scope| Destination {
            host: "db1.lab",
            encrypted: true,
            prod,
            exact_scope,
        };
        // `*` is any host: never to PROD.
        assert!(matches!(
            s.release_to(&star, &to(true, false)),
            Err(Error::AnyHostToProd(_))
        ));
        assert!(s.release_to(&star, &to(false, false)).is_ok());
        // A real pattern is fine for PROD; a jump hop needs the exact name.
        assert!(s.release_to(&domain, &to(true, false)).is_ok());
        assert!(matches!(
            s.release_to(&domain, &to(false, true)),
            Err(Error::ScopeNotExact { .. })
        ));
        assert!(s.release_to(&exact, &to(true, true)).is_ok());
        // "May be sent unencrypted" with only a wildcard is refused at creation.
        let mut c = crate::Credential::new("u", crate::Kind::Password);
        c.hosts = vec!["*.lab".into()];
        c.allow_unencrypted = true;
        assert!(matches!(
            s.add(c, &Secret::from_slice(b"x")),
            Err(Error::Invalid(_))
        ));
    }

    /// "Update the saved password": the same credential (same id, same row count) gets the new secret, its rejected
    /// mark is cleared, and the other sessions' id keeps working with the new password.
    #[test]
    fn an_update_replaces_the_secret_in_place_and_clears_the_rejected_mark() {
        let p = tmp("update");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let id = Held::new(
            Secret::from_slice(b"old-pw"),
            Some("ops"),
            "db1",
            "ops@db1",
            false,
        )
        .store(&mut s)
        .expect("store")
        .0;
        s.mark_rejected(&id);
        let to = Destination {
            host: "db1",
            encrypted: true,
            prod: false,
            exact_scope: false,
        };
        assert!(matches!(s.release_to(&id, &to), Err(Error::Rejected(_))));
        let held = HeldUpdate::new(&id, "ops@db1", Secret::from_slice(b"new-pw-7"));
        assert!(!format!("{held:?}").contains("new-pw"));
        let (same, label) = held.store(&mut s).expect("update");
        assert_eq!((same.as_str(), label.as_str()), (id.as_str(), "ops@db1"));
        assert_eq!(s.list().len(), 1, "no duplicate credential");
        assert!(!s.is_rejected(&id));
        assert_eq!(
            s.release_to(&id, &to).expect("released").secret.expose(),
            b"new-pw-7"
        );
        // Scope and user name are kept (only the secret changed).
        let c = s.details(&id).expect("details");
        assert_eq!(c.hosts, vec!["db1"]);
        assert_eq!(c.username.as_deref(), Some("ops"));
        assert!(
            !std::fs::read_to_string(&p)
                .expect("index")
                .contains("new-pw")
        );
    }

    #[test]
    fn an_update_never_creates_or_touches_anything_else() {
        let p = tmp("update-refused");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        // Unknown id: nothing is created.
        assert!(matches!(
            HeldUpdate::new("c-missing", "x", Secret::from_slice(b"pw")).store(&mut s),
            Err(Error::NotFound(_))
        ));
        assert!(s.list().is_empty() && s.secrets().is_empty());
        // A key passphrase is not a login password.
        let key = s
            .add(
                crate::Credential::new("key", Kind::KeyPassphrase),
                &Secret::from_slice(b"kp"),
            )
            .expect("add");
        assert!(matches!(
            replace_password(&mut s, &key, &Secret::from_slice(b"new")),
            Err(Error::Invalid(_))
        ));
        assert_eq!(s.secret(&key).expect("kept").expose(), b"kp");
        // An empty secret is refused by the store; the old one stays.
        let pw = s
            .add(
                crate::Credential::new("pw", Kind::Password),
                &Secret::from_slice(b"old"),
            )
            .expect("add");
        assert!(replace_password(&mut s, &pw, &Secret::from_slice(b"")).is_err());
        assert_eq!(
            s.release_for_host(&pw, "h").expect("kept").secret.expose(),
            b"old"
        );
        assert_eq!(s.list().len(), 2);
    }

    #[test]
    fn update_texts_and_default_tick() {
        assert!(update_ticked(false));
        assert!(
            !update_ticked(true),
            "PROD: never written without the user's tick"
        );
        assert_eq!(
            refused_text("ops"),
            "The saved password for ops was refused. Type the new password."
        );
        assert_eq!(
            refused_text(" \u{1b}"),
            "The saved password was refused. Type the new password."
        );
        assert_eq!(shared_text(1), None);
        assert_eq!(shared_text(3).as_deref(), Some("used by 3 sessions"));
        let (t, err) = update_notice(&Ok(("c-1".into(), "ops@db1".into())), "macOS Keychain");
        assert!(!err && t.starts_with("Saved password updated") && t.contains("ops@db1"));
        let (t, err) = update_notice(&Err("keychain locked".into()), "macOS Keychain");
        assert!(err && t.contains("keychain locked") && t.contains("old one is still stored"));
    }

    #[test]
    fn notices_name_the_credential_or_the_failure() {
        let (t, err) = notice(&Ok(("c-1".into(), "ops@db1".into())), "macOS Keychain");
        assert!(!err && t.contains("ops@db1") && t.contains("macOS Keychain"));
        let (t, err) = notice(&Err("keychain locked.".into()), "macOS Keychain");
        assert!(err && t.contains("keychain locked") && t.contains("nothing was stored"));
        let (t, _) = notice(&Err(" ".into()), "x");
        assert!(t.contains("unknown error"));
    }

    /// VNC Remember blocking test 3: host credentials (one for the same name, any host, `*`) never answer a VNC
    /// identity, and the VNC credential never answers a host or another route's identity.
    #[test]
    fn vnc_and_host_credentials_never_answer_each_other() {
        let p = tmp("vnc-isolation");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = "vnc/desk.example:5900";
        let to = |identity| crate::IdentityDestination {
            identity,
            encrypted: true,
            prod: false,
        };
        for hosts in [
            vec!["desk.example".to_string()],
            Vec::new(),
            vec!["*".to_string()],
        ] {
            let mut c = crate::Credential::new("host", Kind::Password);
            c.hosts = hosts.clone();
            let id = s.add(c, &Secret::from_slice(b"host-pw")).expect("add");
            assert!(
                matches!(
                    s.release_identity(&id, &to(ident)),
                    Err(Error::NotThisIdentity { .. })
                ),
                "{hosts:?}"
            );
        }
        let vnc = Held::new_identity(
            Secret::from_slice(b"vnc-pw"),
            None,
            ident,
            "VNC desk",
            false,
        )
        .store(&mut s)
        .expect("store")
        .0;
        for host in ["desk.example", "desk.example:5900", ident] {
            for exact_scope in [false, true] {
                let d = Destination {
                    host,
                    encrypted: true,
                    prod: false,
                    exact_scope,
                };
                assert!(s.release_to(&vnc, &d).is_err(), "{host} {exact_scope}");
            }
        }
        for other in [
            "vnc/desk.example:5901",
            "vnc@bastion.example:22/desk.example:5900",
            "vnc@bastion-b.example:22/desk.example:5900",
        ] {
            assert!(
                matches!(
                    s.release_identity(&vnc, &to(other)),
                    Err(Error::NotThisIdentity { .. })
                ),
                "{other}"
            );
        }
        assert_eq!(
            s.release_identity(&vnc, &to(ident))
                .expect("its own identity")
                .secret
                .expose(),
            b"vnc-pw"
        );
    }

    /// VNC Remember blocking test 11 (the vault side): "Update the saved password" replaces the secret of the same
    /// VNC credential, only for exactly its identity; it clears the rejected mark and creates nothing.
    #[test]
    fn a_vnc_update_replaces_the_same_credential_for_its_identity_only() {
        let p = tmp("vnc-identity-update");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = "vnc@bastion.example:22/127.0.0.1:5900";
        let id = Held::new_identity(
            Secret::from_slice(b"old-pw"),
            None,
            ident,
            "VNC desk",
            false,
        )
        .store(&mut s)
        .expect("store")
        .0;
        let mut host = crate::Credential::new("ssh", Kind::Password);
        host.hosts = vec!["bastion.example".into()];
        let host = s.add(host, &Secret::from_slice(b"ssh-pw")).expect("add");
        s.mark_rejected(&id);
        // Another tunnel to the same loopback console, and a host credential: refused, nothing written.
        for (cred, other) in [
            (id.as_str(), "vnc@bastion-b.example:22/127.0.0.1:5900"),
            (id.as_str(), "vnc/127.0.0.1:5900"),
            (host.as_str(), ident),
        ] {
            let e = replace_identity_password(
                &mut s,
                cred,
                other,
                &Secret::from_slice(b"x"),
                true,
                false,
            )
            .expect_err("refused");
            assert!(matches!(e, Error::NotThisIdentity { .. }), "{e}");
            assert!(
                !format!("{e} {e:?}").contains("bastion"),
                "no host in the error"
            );
        }
        assert!(s.is_rejected(&id), "the mark stays with the old secret");
        let held = HeldUpdate::new_identity(
            &id,
            "VNC desk",
            ident,
            Secret::from_slice(b"new-pw"),
            true,
            false,
        );
        let shown = format!("{held:?}");
        assert!(
            !shown.contains("bastion") && !shown.contains("new-pw"),
            "{shown}"
        );
        let (same, label) = held.store(&mut s).expect("update");
        assert_eq!((same.as_str(), label.as_str()), (id.as_str(), "VNC desk"));
        assert_eq!(s.list().len(), 2, "nothing created");
        assert!(!s.is_rejected(&id));
        let to = crate::IdentityDestination {
            identity: ident,
            encrypted: true,
            prod: false,
        };
        assert_eq!(
            s.release_identity(&id, &to)
                .expect("release")
                .secret
                .expose(),
            b"new-pw"
        );
        assert_eq!(
            s.release_for_host(&host, "bastion.example")
                .expect("untouched")
                .secret
                .expose(),
            b"ssh-pw"
        );
    }

    /// "Update the saved password" on a channel the vault wouldn't release the password on writes nothing: an
    /// unencrypted channel without "may be sent unencrypted", and PROD without encryption even with it.
    #[test]
    fn a_vnc_update_is_refused_where_the_password_would_not_be_released() {
        let p = tmp("vnc-identity-update-plain");
        let mut s = CredentialStore::load(&p, MemoryStore::new()).expect("load");
        let ident = "vnc/desk.example:5900";
        let tls_only =
            Held::new_identity(Secret::from_slice(b"old-tls"), None, ident, "VNC a", false)
                .store(&mut s)
                .expect("store")
                .0;
        let plain_ok =
            Held::new_identity(Secret::from_slice(b"old-plain"), None, ident, "VNC b", true)
                .store(&mut s)
                .expect("store")
                .0;
        for (id, prod) in [(&tls_only, false), (&tls_only, true), (&plain_ok, true)] {
            let e =
                HeldUpdate::new_identity(id, "VNC", ident, Secret::from_slice(b"new"), false, prod)
                    .store(&mut s)
                    .expect_err("refused");
            assert!(
                matches!(e, Error::Unencrypted { prod: p, .. } if p == prod),
                "{e}"
            );
        }
        let to = |encrypted| crate::IdentityDestination {
            identity: ident,
            encrypted,
            prod: false,
        };
        assert_eq!(
            s.release_identity(&tls_only, &to(true))
                .unwrap()
                .secret
                .expose(),
            b"old-tls"
        );
        assert_eq!(
            s.release_identity(&plain_ok, &to(false))
                .unwrap()
                .secret
                .expose(),
            b"old-plain"
        );
        // With the flag, off PROD, the unencrypted update goes through.
        HeldUpdate::new_identity(
            &plain_ok,
            "VNC b",
            ident,
            Secret::from_slice(b"new-plain"),
            false,
            false,
        )
        .store(&mut s)
        .expect("update");
        assert_eq!(
            s.release_identity(&plain_ok, &to(false))
                .unwrap()
                .secret
                .expose(),
            b"new-plain"
        );
    }
}
