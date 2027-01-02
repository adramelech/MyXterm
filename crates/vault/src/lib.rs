//! MyXterm secrets.
//!
//! - [`SecretStore`]: where secret bytes live. The only persistent backends are the OS stores: `KeychainStore`
//!   (macOS Keychain), `CredentialManagerStore` (Windows Credential Manager) and `SecretServiceStore` (Linux Secret
//!   Service over D-Bus). [`platform_store`] picks the one for this OS. Other OSes get [`Unsupported`]; a Linux
//!   session without a Secret Service gets [`Error::Unavailable`]. There is no file fallback, plaintext or otherwise
//!   (ENGINEERING_RULES §5, REG-022).
//! - [`credentials`]: named, reusable credentials. One keychain item per credential holds a small versioned record:
//!   the secret plus its authoritative scope (user name, allowed hosts). `credentials.toml` is only a non-authoritative
//!   index (id, label, kind, presence flag) for drawing lists without touching the keychain; it never holds a secret
//!   and is never trusted for the scope (DES-005 B1).
//! - [`external`]: 1Password, Bitwarden and KeePassXC as read-only credential sources (VAULT-102). A credential
//!   may name an [`ExternalRef`] instead of holding a secret; the secret is fetched through the vendor CLI only at
//!   release time, after the scope check, and never cached.
//! - [`file_store`]: the encrypted vault file (VAULT-002, ADR-0008), a store the person chooses. Never a fallback.
//! - [`moving`]: the way of all secrets from one store to the other; [`auto_lock`]: when the vault file locks by itself.
//! - `askpass` (Unix): the `SSH_ASKPASS` adapter that hands one stored password to system OpenSSH without argv,
//!   environment secrets or typing into the PTY. On Windows, stored passwords reach SSH only with the native SSH
//!   engine (M06): Windows OpenSSH has no ControlMaster and the adapter's peer checks are Unix-specific.
//!
//! Background: `docs/architecture/adr/ADR-0003-vault-keychain.md`.

#![forbid(unsafe_code)]

pub mod api_tokens;
#[cfg(unix)]
pub mod askpass;
pub mod at_sign_in;
pub mod auto_lock;
pub mod credentials;
pub mod external;
pub mod file_store;
#[cfg(target_os = "macos")]
mod keychain;
pub mod moving;
pub mod otp;
pub mod queue;
pub mod remember;
#[cfg(target_os = "linux")]
mod secret_service;
#[cfg(windows)]
mod wincred;

pub use credentials::{
    AgentRefusal, AgentUse, Credential, CredentialStore, Destination, ImportItem, IndexEntry, Kind,
    PendingRelease, Release, Remember, default_label, host_matches, store_import,
};
pub use external::{
    BitwardenField, Cancel, CliProvider, CliText, ExecIdentity, ExternalRef, FetchContext,
    FetchHandle, FetchOptions, FetchQueue, Fetched, Problem, Provider, ProviderKind, Providers,
    TestHandle, TestReport, TrustProblem, Untrusted, Version,
};
pub use file_store::VaultFile;
#[cfg(target_os = "macos")]
pub use keychain::{KeychainStore, place as keychain_place};
#[cfg(target_os = "linux")]
pub use secret_service::SecretServiceStore;
#[cfg(windows)]
pub use wincred::CredentialManagerStore;

/// What the UI says when no OS secret store answers (Linux without a Secret Service provider). Never a plaintext
/// fallback.
pub const UNAVAILABLE_HINT: &str = "no keyring service; install gnome-keyring or KeePassXC Secret Service, or use the encrypted vault when available. MyXterm never writes passwords to a plain file";

/// Service name (macOS keychain service, Windows target prefix, Linux `application` attribute) of release builds.
/// The Mac App Store edition keeps its own items: the two editions never read or delete each other's.
pub const SERVICE: &str = if myxterm_paths::MAC_APP_STORE {
    "org.myxterm.MyXterm.mas"
} else {
    "org.myxterm.MyXterm"
};
/// Service name of debug builds and of any build run with `MYXTERM_DEV_KEYCHAIN=1`, so development never touches
/// real items.
pub const DEV_SERVICE: &str = "org.myxterm.MyXterm.dev";

/// [`DEV_SERVICE`] with `debug_assertions` or `MYXTERM_DEV_KEYCHAIN=1`, else [`SERVICE`].
pub fn service_name() -> &'static str {
    let dev = cfg!(debug_assertions)
        || std::env::var_os("MYXTERM_DEV_KEYCHAIN").as_deref() == Some(std::ffi::OsStr::new("1"));
    if dev { DEV_SERVICE } else { SERVICE }
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Secret bytes (a password or key passphrase). Zeroized on drop; `Debug` prints `Secret(***)`.
///
/// There is deliberately no `Clone`, `Display`, `PartialEq` or `Serialize` (DES-005 §9.3): the bytes leave
/// this type only through [`Secret::expose`], and every copy is an explicit [`Secret::from_slice`].
pub struct Secret(Zeroizing<Vec<u8>>);

impl Secret {
    /// Upper bound for any secret this crate stores or reads back (passwords and passphrases are far smaller).
    pub const MAX_LEN: usize = 64 * 1024;

    /// Takes ownership of `bytes` without copying (so no unzeroized copy is left behind).
    pub fn new(bytes: Vec<u8>) -> Secret {
        Secret(Zeroizing::new(bytes))
    }

    pub fn from_slice(bytes: &[u8]) -> Secret {
        Secret::new(bytes.to_vec())
    }

    /// The secret bytes. Keep the borrow short and never log it.
    pub fn expose(&self) -> &[u8] {
        &self.0
    }

    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn expose_mut(&mut self) -> &mut [u8] {
        &mut self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for Secret {
    fn from(s: String) -> Secret {
        Secret::new(s.into_bytes())
    }
}

impl Zeroize for Secret {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

// `Zeroizing<Vec<u8>>` wipes the whole buffer when dropped.
impl ZeroizeOnDrop for Secret {}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(***)")
    }
}

#[derive(Debug)]
pub enum Error {
    Io(PathBuf, std::io::Error),
    Parse(PathBuf, String),
    /// Rejected input (bad id, label, host pattern, oversized secret...). Never contains secret bytes.
    Invalid(String),
    /// No credential with this id.
    NotFound(String),
    /// The credential exists but its secret is missing from the keychain.
    MissingSecret(String),
    /// The passphrase of a key file: it unlocks a file on this machine and is never sent to a server
    /// (GHSA-46cm-f6wh-mw2h).
    KeyPassphrase(String),
    /// The login names another user (`of`) than the one who signs in.
    OtherUser {
        id: String,
        of: String,
    },
    /// The credential's `hosts` list does not allow sending its secret to this host.
    HostNotAllowed {
        id: String,
        host: String,
    },
    /// The index (`credentials.toml`) and the keychain record disagree; nothing is released.
    Inconsistent(String),
    /// The stored secret was rejected by a server (askpass saw a second prompt); it is not sent automatically again
    /// until it is rotated or the user confirms it ([`CredentialStore::confirm`]).
    Rejected(String),
    /// Imported from another program and no server has accepted it yet: it is sent only when a person agrees to it
    /// ([`Destination::confirmed`]).
    NotAccepted(String),
    /// The destination channel is unencrypted (plain FTP, Telnet, serial) and the credential doesn't carry "may be
    /// sent unencrypted" with an explicit host, or the session is PROD (no unencrypted protocols there).
    Unencrypted {
        id: String,
        prod: bool,
    },
    /// The password would be typed into a terminal (AUTO-107), and one of the conditions of [`Destination::in_band`] isn't
    /// met.
    NotIntoTerminal(String),
    /// An any-host credential (no host list, or only `*` patterns) is never released to a PROD session.
    AnyHostToProd(String),
    /// The destination needs a credential that names this host exactly (a jump hop's own credential); this one only
    /// matches it through a wildcard.
    ScopeNotExact {
        id: String,
        host: String,
    },
    /// The saved session a login was asked for leads elsewhere by now, or names another login (GHSA-46cm-f6wh-mw2h).
    SessionChanged,
    /// No OS secret store is reachable (e.g. no Secret Service on this Linux session). The UI explains how to get
    /// one; MyXterm never falls back to a file.
    Unavailable(String),
    /// The OS keychain refused or failed (locked, access denied, ...), or its record is malformed.
    Backend(String),
    /// No OS keychain backend on this platform yet.
    Unsupported,
    /// An external password manager's CLI isn't installed (message says how to install it).
    NotInstalled(String),
    /// The executable for an external password manager may not run: not confirmed yet, changed since it was
    /// confirmed, gone, or unsafe (owner/permissions). Nothing was run.
    Untrusted(Box<external::Untrusted>),
    /// The external password manager is locked or not signed in. `Display` is MyXterm's own hint; the CLI's text,
    /// if any, is only in `cli_text` (MyXterm never takes the provider's master password).
    Locked {
        provider: external::ProviderKind,
        cli_text: external::CliText,
    },
    /// The external password manager's CLI failed. `Display` is MyXterm's own message; the CLI's stderr is kept
    /// apart in `cli_text` (sanitized, withheld if it contained a secret).
    Provider {
        provider: external::ProviderKind,
        problem: external::Problem,
        cli_text: external::CliText,
    },
    /// The external password manager didn't answer in time; its process was killed.
    Timeout(String),
    /// The login was changed or deleted between the first look and the last ([`CredentialStore::finish_release`]): what
    /// was fetched isn't handed out.
    ChangedMeanwhile(String),
    /// The fetch was cancelled (by the user or because the connection went away).
    Cancelled,
    /// The credential is never sent on an AI agent's connection (MCP-001), for this reason.
    NotForAgents {
        id: String,
        why: AgentRefusal,
    },
    /// The encrypted vault file (VAULT-002): locked, missing, damaged...
    VaultFile(file_store::Problem),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Io(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Parse(p, e) => write!(f, "{}: {e}", p.display()),
            Error::Invalid(m) => write!(f, "invalid credential data: {m}"),
            Error::NotFound(id) => write!(f, "no credential `{id}`"),
            Error::MissingSecret(id) => {
                write!(f, "the secret for credential `{id}` is missing from the keychain")
            }
            Error::OtherUser { id, of } => write!(f, "credential {id} is for user {of}"),
            Error::KeyPassphrase(id) => write!(
                f,
                "credential `{id}` is the passphrase of a key file; it is never sent to a server"
            ),
            Error::HostNotAllowed { id, host } => {
                write!(f, "credential `{id}` may not be sent to `{host}`")
            }
            Error::Inconsistent(id) => write!(
                f,
                "credential `{id}`: the index and the keychain record disagree; nothing was sent"
            ),
            Error::Rejected(id) => write!(
                f,
                "the stored secret of credential `{id}` was rejected; confirm or rotate it before it is sent again"
            ),
            Error::NotAccepted(id) => write!(
                f,
                "credential `{id}` was imported and no server has accepted it yet; sign in with it once in a tab"
            ),
            Error::Unencrypted { id, prod: true } => write!(
                f,
                "credential `{id}` isn't sent over an unencrypted connection to a PROD session"
            ),
            Error::Unencrypted { id, prod: false } => write!(
                f,
                "credential `{id}` may not be sent unencrypted: tick \"May be sent unencrypted\" for it in Credentials (it also needs an explicit host)"
            ),
            Error::NotIntoTerminal(id) => write!(
                f,
                "credential `{id}` may not be typed into this terminal: it needs \"May be typed into a terminal\", this very host in its list, and the right user name"
            ),
            Error::AnyHostToProd(id) => write!(
                f,
                "credential `{id}` allows any host, so it isn't released to a PROD session; give it an explicit host list"
            ),
            Error::NotForAgents { id, why } => {
                write!(f, "credential `{id}` is not sent for AI agents: {}", why.text())
            }
            Error::ScopeNotExact { id, host } => write!(
                f,
                "credential `{id}` matches `{host}` only through a wildcard; a jump host gets only a credential that lists it exactly"
            ),
            Error::SessionChanged => f.write_str("the session changed meanwhile"),
            Error::Unavailable(m) => write!(f, "{m}; {UNAVAILABLE_HINT}"),
            Error::Backend(m) => write!(f, "keychain error: {m}"),
            Error::Unsupported => f.write_str(
                "no OS keychain backend on this platform yet (VAULT-001); MyXterm never writes secrets to a file",
            ),
            Error::NotInstalled(m) => f.write_str(m),
            Error::Untrusted(u) => write!(f, "{u}"),
            Error::Locked { provider, .. } => f.write_str(&external::locked_message(*provider)),
            Error::Provider {
                provider, problem, ..
            } => f.write_str(&external::provider_message(*provider, *problem)),
            Error::Timeout(m) => f.write_str(m),
            Error::ChangedMeanwhile(id) => write!(
                f,
                "credential `{id}` was changed or deleted while its password was being fetched; nothing was sent"
            ),
            Error::Cancelled => f.write_str("cancelled; nothing was sent"),
            Error::VaultFile(p) => write!(f, "{p}"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// What a provider CLI printed, for a separate, labelled block in the UI. Never part of `Display`; never log it.
    pub fn cli_text(&self) -> Option<String> {
        match self {
            Error::Locked { cli_text, .. } | Error::Provider { cli_text, .. } => cli_text.display(),
            _ => None,
        }
    }

    /// The same failure for another request that waited for it.
    pub(crate) fn for_another_waiter(&self) -> Error {
        match self {
            Error::Invalid(m) => Error::Invalid(m.clone()),
            Error::NotInstalled(m) => Error::NotInstalled(m.clone()),
            Error::Untrusted(u) => Error::Untrusted(u.clone()),
            Error::Locked { provider, cli_text } => Error::Locked {
                provider: *provider,
                cli_text: cli_text.clone(),
            },
            Error::Provider {
                provider,
                problem,
                cli_text,
            } => Error::Provider {
                provider: *provider,
                problem: *problem,
                cli_text: cli_text.clone(),
            },
            Error::Timeout(m) => Error::Timeout(m.clone()),
            Error::Cancelled => Error::Cancelled,
            other => Error::Backend(other.to_string()),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// Maximum credential id length.
pub const MAX_ID_LEN: usize = 64;

/// Ids are `[A-Za-z0-9._-]{1,64}` so they are safe as keychain account names and in file names/logs.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_LEN
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub(crate) fn check_id(id: &str) -> Result<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(Error::Invalid(
            "credential id must be 1-64 characters of A-Z a-z 0-9 . _ -".into(),
        ))
    }
}

pub(crate) fn check_secret(secret: &Secret) -> Result<()> {
    if secret.is_empty() {
        Err(Error::Invalid("the secret is empty".into()))
    } else if secret.len() > Secret::MAX_LEN {
        Err(Error::Invalid(format!(
            "the secret is longer than {} bytes",
            Secret::MAX_LEN
        )))
    } else {
        Ok(())
    }
}

/// Where secret bytes are kept, keyed by credential id.
pub trait SecretStore: Send + Sync {
    /// `Ok(None)` when no secret is stored under `id`.
    fn get(&self, id: &str) -> Result<Option<Secret>>;
    /// Creates or replaces the secret stored under `id`.
    fn set(&self, id: &str, secret: &Secret) -> Result<()>;
    /// `Ok(true)` if a secret was deleted, `Ok(false)` if there was none.
    fn delete(&self, id: &str) -> Result<bool>;

    /// [`SecretStore::get`] for each of `ids`, in their order.
    fn get_many(&self, ids: &[&str]) -> Result<Vec<Option<Secret>>> {
        ids.iter().map(|id| self.get(id)).collect()
    }
    /// [`SecretStore::set`] for each. After an error some may be stored.
    fn set_many(&self, items: &[(&str, &Secret)]) -> Result<()> {
        items.iter().try_for_each(|(id, s)| self.set(id, s))
    }
    /// [`SecretStore::delete`] for each: whether any was there. After an error some may be gone.
    fn delete_many(&self, ids: &[&str]) -> Result<bool> {
        ids.iter()
            .try_fold(false, |any, id| Ok(self.delete(id)? || any))
    }
}

impl<T: SecretStore + ?Sized> SecretStore for &T {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        (**self).get(id)
    }
    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        (**self).set(id, secret)
    }
    fn delete(&self, id: &str) -> Result<bool> {
        (**self).delete(id)
    }
    fn get_many(&self, ids: &[&str]) -> Result<Vec<Option<Secret>>> {
        (**self).get_many(ids)
    }
    fn set_many(&self, items: &[(&str, &Secret)]) -> Result<()> {
        (**self).set_many(items)
    }
    fn delete_many(&self, ids: &[&str]) -> Result<bool> {
        (**self).delete_many(ids)
    }
}

impl<T: SecretStore + ?Sized> SecretStore for Box<T> {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        (**self).get(id)
    }
    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        (**self).set(id, secret)
    }
    fn delete(&self, id: &str) -> Result<bool> {
        (**self).delete(id)
    }
    fn get_many(&self, ids: &[&str]) -> Result<Vec<Option<Secret>>> {
        (**self).get_many(ids)
    }
    fn set_many(&self, items: &[(&str, &Secret)]) -> Result<()> {
        (**self).set_many(items)
    }
    fn delete_many(&self, ids: &[&str]) -> Result<bool> {
        (**self).delete_many(ids)
    }
}

impl<T: SecretStore + ?Sized> SecretStore for Arc<T> {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        (**self).get(id)
    }
    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        (**self).set(id, secret)
    }
    fn delete(&self, id: &str) -> Result<bool> {
        (**self).delete(id)
    }
    fn get_many(&self, ids: &[&str]) -> Result<Vec<Option<Secret>>> {
        (**self).get_many(ids)
    }
    fn set_many(&self, items: &[(&str, &Secret)]) -> Result<()> {
        (**self).set_many(items)
    }
    fn delete_many(&self, ids: &[&str]) -> Result<bool> {
        (**self).delete_many(ids)
    }
}

/// In-process store for tests. Nothing is persisted.
#[derive(Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, Secret>>,
}

impl MemoryStore {
    /// Hard cap on stored items (bounded everything, ENGINEERING_RULES §4).
    pub const MAX_ITEMS: usize = 100_000;

    pub fn new() -> MemoryStore {
        MemoryStore::default()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Secret>> {
        self.items.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl std::fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "MemoryStore({} items)", self.len())
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        check_id(id)?;
        Ok(self.lock().get(id).map(|s| Secret::from_slice(s.expose())))
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        check_id(id)?;
        check_secret(secret)?;
        let mut items = self.lock();
        if items.len() >= Self::MAX_ITEMS && !items.contains_key(id) {
            return Err(Error::Backend("memory store is full".into()));
        }
        items.insert(id.to_string(), Secret::from_slice(secret.expose()));
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<bool> {
        check_id(id)?;
        Ok(self.lock().remove(id).is_some())
    }
}

/// The backend for platforms without OS keychain support yet: every call fails with [`Error::Unsupported`].
/// It never falls back to a file.
#[derive(Debug, Default, Clone, Copy)]
pub struct Unsupported;

impl SecretStore for Unsupported {
    fn get(&self, _id: &str) -> Result<Option<Secret>> {
        Err(Error::Unsupported)
    }
    fn set(&self, _id: &str, _secret: &Secret) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn delete(&self, _id: &str) -> Result<bool> {
        Err(Error::Unsupported)
    }
}

/// The OS secret store for this platform: [`KeychainStore`] (macOS), `CredentialManagerStore` (Windows),
/// `SecretServiceStore` (Linux), [`Unsupported`] elsewhere. Never a file.
pub fn platform_store() -> Box<dyn SecretStore> {
    #[cfg(target_os = "macos")]
    {
        Box::new(KeychainStore::new())
    }
    #[cfg(windows)]
    {
        Box::new(CredentialManagerStore::new())
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(SecretServiceStore::new())
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        Box::new(Unsupported)
    }
}

/// Whether this platform's OS secret store answers at all, without reading or writing an item and without an unlock
/// prompt. On Linux this asks the D-Bus session bus for a Secret Service provider and its default collection
/// ([`Error::Unavailable`] with [`UNAVAILABLE_HINT`] when there is none); elsewhere the store is part of the OS and
/// this is `Ok`. Blocks on Linux (D-Bus round trips): call it off the UI thread.
pub fn probe_platform_store() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        SecretServiceStore::new().probe()
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_is_redacted() {
        let s = Secret::from("hunter2".to_string());
        assert_eq!(format!("{s:?}"), "Secret(***)");
        assert_eq!(format!("{:?}", Some(&s)), "Some(Secret(***))");
        assert_eq!(s.expose(), b"hunter2");
    }

    #[test]
    fn secret_is_zeroize_on_drop_and_explicit_zeroize_clears() {
        fn assert_zeroize_on_drop<T: ZeroizeOnDrop>() {}
        assert_zeroize_on_drop::<Secret>();
        let mut s = Secret::from_slice(b"correct horse");
        s.zeroize();
        assert!(s.is_empty());
    }

    #[test]
    fn memory_store_round_trip_and_id_validation() {
        let m = MemoryStore::new();
        assert!(m.get("c-1").expect("get").is_none());
        m.set("c-1", &Secret::from_slice(b"a")).expect("set");
        assert_eq!(m.get("c-1").expect("get").expect("some").expose(), b"a");
        m.set("c-1", &Secret::from_slice(b"b")).expect("replace");
        assert_eq!(m.get("c-1").expect("get").expect("some").expose(), b"b");
        assert!(m.delete("c-1").expect("delete"));
        assert!(!m.delete("c-1").expect("delete again"));
        assert!(matches!(m.get("bad id"), Err(Error::Invalid(_))));
        assert!(matches!(m.get(""), Err(Error::Invalid(_))));
        assert!(matches!(
            m.set("c-2", &Secret::new(Vec::new())),
            Err(Error::Invalid(_))
        ));
        assert!(matches!(
            m.set("c-2", &Secret::new(vec![b'x'; Secret::MAX_LEN + 1])),
            Err(Error::Invalid(_))
        ));
    }

    fn real_store_opted_in() -> bool {
        let on =
            std::env::var_os("MYXTERM_TEST_KEYCHAIN").as_deref() == Some(std::ffi::OsStr::new("1"));
        if !on {
            eprintln!("skipped: set MYXTERM_TEST_KEYCHAIN=1 to run against the OS secret store");
        }
        on
    }

    /// Real OS store round trip (Keychain / Credential Manager / Secret Service). Opt-in:
    /// `MYXTERM_TEST_KEYCHAIN=1 cargo nextest run -p myxterm-vault real_`. Uses the `.dev` service and always cleans up.
    #[test]
    fn real_platform_store_create_read_rotate_delete() {
        if !real_store_opted_in() {
            return;
        }
        assert_eq!(
            service_name(),
            DEV_SERVICE,
            "tests never touch release items"
        );
        let id = format!("myxterm-selftest-{}", std::process::id());
        let store = platform_store();

        struct Cleanup<'a>(&'a dyn SecretStore, &'a str);
        impl Drop for Cleanup<'_> {
            fn drop(&mut self) {
                let _ = self.0.delete(self.1);
            }
        }
        let _cleanup = Cleanup(store.as_ref(), &id);

        assert!(store.get(&id).expect("get before create").is_none());
        store
            .set(&id, &Secret::from_slice(b"first-secret"))
            .expect("create");
        assert_eq!(
            store.get(&id).expect("read").expect("present").expose(),
            b"first-secret"
        );
        store
            .set(&id, &Secret::from_slice(b"rotated-secret"))
            .expect("rotate");
        assert_eq!(
            store
                .get(&id)
                .expect("read rotated")
                .expect("present")
                .expose(),
            b"rotated-secret"
        );
        assert!(store.delete(&id).expect("delete"));
        assert!(store.get(&id).expect("get after delete").is_none());
        assert!(!store.delete(&id).expect("delete again"));
    }

    /// A named credential end to end over the real OS store (record encoding, scope check, delete). Same opt-in.
    #[test]
    fn real_platform_store_named_credential() {
        if !real_store_opted_in() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("myxterm-vault-real-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s =
            CredentialStore::load(dir.join("credentials.toml"), platform_store()).expect("load");
        let mut c = Credential::new("selftest", Kind::Password);
        c.username = Some("selftest".into());
        c.hosts = vec!["selftest.invalid".into()];
        let id = s
            .add(c, &Secret::from_slice(b"selftest-secret"))
            .expect("add");

        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = platform_store().delete(&self.0);
            }
        }
        let _cleanup = Cleanup(id.clone());

        let r = s
            .release_for_host(&id, "selftest.invalid")
            .expect("release");
        assert_eq!(r.secret.expose(), b"selftest-secret");
        assert!(!s.allows_host(&id, "other.invalid").expect("scope"));
        assert!(s.delete(&id).expect("delete"));
        assert!(platform_store().get(&id).expect("get").is_none());

        // "Remember this password" with "may be sent unencrypted" (record v3) over the real store.
        let unenc = s
            .remember(
                &Remember {
                    label: "selftest@selftest.invalid",
                    username: Some("selftest"),
                    host: "selftest.invalid",
                    allow_unencrypted: true,
                },
                &Secret::from_slice(b"selftest-unencrypted"),
            )
            .expect("remember");
        let _cleanup2 = Cleanup(unenc.clone());
        let plain = Destination {
            user: None,
            host: "selftest.invalid",
            encrypted: false,
            prod: false,
            exact_scope: false,
            confirmed: false,
            in_band: false,
        };
        let reloaded =
            CredentialStore::load(dir.join("credentials.toml"), platform_store()).expect("reload");
        assert_eq!(
            reloaded
                .release_to(&unenc, &plain)
                .expect("flagged")
                .secret
                .expose(),
            b"selftest-unencrypted"
        );
        assert!(matches!(
            reloaded.release_to(
                &unenc,
                &Destination {
                    user: None,
                    prod: true,
                    ..plain
                }
            ),
            Err(Error::Unencrypted { prod: true, .. })
        ));
        assert!(s.delete(&unenc).expect("delete"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_secret_store_message_says_what_to_install_and_never_offers_a_file() {
        let t = Error::Unavailable("no Secret Service provider on the D-Bus session bus".into())
            .to_string();
        for needle in [
            "no Secret Service provider",
            "no keyring service",
            "install gnome-keyring or KeePassXC Secret Service",
            "encrypted vault",
            "never writes passwords to a plain file",
        ] {
            assert!(t.contains(needle), "{t}");
        }
    }

    #[test]
    fn unsupported_backend_always_fails_clearly() {
        let u = Unsupported;
        assert!(matches!(u.get("c-1"), Err(Error::Unsupported)));
        assert!(matches!(
            u.set("c-1", &Secret::from_slice(b"x")),
            Err(Error::Unsupported)
        ));
        assert!(matches!(u.delete("c-1"), Err(Error::Unsupported)));
        assert!(
            Error::Unsupported
                .to_string()
                .contains("never writes secrets")
        );
    }
}
