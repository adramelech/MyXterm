//! macOS Keychain backend (Security.framework generic-password items via the `security-framework` crate).
//!
//! Item layout: class generic password, service [`KeychainStore::SERVICE`] (release builds) or
//! [`KeychainStore::DEV_SERVICE`] (debug builds, or `MYXTERM_DEV_KEYCHAIN=1`, so dev builds never touch real items),
//! account = credential id, label `MyXterm credential <id>`, kind (description) `MyXterm credential`, explicitly
//! not synchronizable (no iCloud Keychain). Labels never contain hostnames or user names, so Keychain Access and other
//! apps listing items learn nothing about the user's infrastructure; the scope lives inside the item's value.
//!
//! No `userPresence` access control: that needs the data-protection keychain, which needs a keychain-access-group
//! entitlement and a real signing identity (DES-005 B5). `Credential::require_presence` is an app-level gate.
//!
//! Items go to the user's default (login) keychain. Its ACL lets the creating application read the item without a
//! prompt; another binary (or a rebuilt, differently signed one) gets the system "allow access" prompt. The bytes
//! pass through a `CFData` owned by Security.framework, which we cannot zeroize; our own copy is a [`Secret`].

use crate::{Error, Result, Secret, SecretStore, check_id, check_secret};
use security_framework::passwords::{
    PasswordOptions, delete_generic_password_options, generic_password,
    set_generic_password_options,
};

/// `errSecItemNotFound`.
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

#[derive(Debug, Clone)]
pub struct KeychainStore {
    service: String,
}

impl Default for KeychainStore {
    fn default() -> Self {
        KeychainStore::new()
    }
}

impl KeychainStore {
    /// The keychain service name of every item written by a release build.
    pub const SERVICE: &'static str = crate::SERVICE;
    /// The service name used by debug builds and when `MYXTERM_DEV_KEYCHAIN=1`.
    pub const DEV_SERVICE: &'static str = crate::DEV_SERVICE;

    /// The store for this build: service [`crate::service_name`].
    pub fn new() -> KeychainStore {
        KeychainStore {
            service: crate::service_name().to_string(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    fn options(&self, id: &str) -> PasswordOptions {
        let mut o = PasswordOptions::new_generic_password(&self.service, id);
        o.set_access_synchronized(Some(false));
        #[cfg(feature = "mac-app-store")]
        if has_protected_keychain() {
            o.use_protected_keychain();
        }
        o
    }
}

/// The Mac App Store edition (MAS-001) keeps its items in the data protection keychain: only programs with this app's own
/// signature reach them there, and there is no "allow access" question. macOS gives it to signed programs with an
/// application identifier. A build signed ad hoc for tests has none and uses the login keychain. That is a property of the
/// signature, asked once per run with a name that is never stored; an error on a real item never changes the place.
#[cfg(feature = "mac-app-store")]
fn has_protected_keychain() -> bool {
    /// `errSecMissingEntitlement`.
    const MISSING_ENTITLEMENT: i32 = -34018;
    static HAS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *HAS.get_or_init(|| {
        let mut o = PasswordOptions::new_generic_password(crate::SERVICE, "myxterm-keychain-probe");
        o.use_protected_keychain();
        !matches!(generic_password(o), Err(e) if e.code() == MISSING_ENTITLEMENT)
    })
}

/// Whether this program keeps its items in the data protection keychain (the self-check says so).
pub fn is_protected() -> bool {
    #[cfg(feature = "mac-app-store")]
    return has_protected_keychain();
    #[cfg(not(feature = "mac-app-store"))]
    false
}

fn backend(what: &str, e: security_framework::base::Error) -> Error {
    // The OSStatus message never contains the secret.
    Error::Backend(format!("{what} failed: {e} (OSStatus {})", e.code()))
}

impl SecretStore for KeychainStore {
    fn get(&self, id: &str) -> Result<Option<Secret>> {
        check_id(id)?;
        match generic_password(self.options(id)) {
            Ok(bytes) => {
                let secret = Secret::new(bytes);
                if secret.len() > Secret::MAX_LEN {
                    return Err(Error::Backend(format!(
                        "keychain item for `{id}` is larger than {} bytes",
                        Secret::MAX_LEN
                    )));
                }
                Ok(Some(secret))
            }
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(backend("keychain read", e)),
        }
    }

    fn set(&self, id: &str, secret: &Secret) -> Result<()> {
        check_id(id)?;
        check_secret(secret)?;
        let mut options = self.options(id);
        options.set_label(&format!("MyXterm credential {id}"));
        options.set_description("MyXterm credential");
        set_generic_password_options(secret.expose(), options)
            .map_err(|e| backend("keychain write", e))
    }

    fn delete(&self, id: &str) -> Result<bool> {
        check_id(id)?;
        match delete_generic_password_options(self.options(id)) {
            Ok(()) => Ok(true),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(false),
            Err(e) => Err(backend("keychain delete", e)),
        }
    }
}
