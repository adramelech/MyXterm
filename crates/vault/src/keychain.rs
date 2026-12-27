//! macOS Keychain backend (Security.framework generic-password items via the `security-framework` crate).
//!
//! Item layout: class generic password, service [`KeychainStore::SERVICE`] (release builds) or
//! [`KeychainStore::DEV_SERVICE`] (debug builds, or `MYXTERM_DEV_KEYCHAIN=1`, so dev builds never touch real items),
//! account = credential id, label `MyXterm credential <id>`, kind (description) `MyXterm credential`, explicitly
//! not synchronizable (no iCloud Keychain). Labels never contain hostnames or user names, so Keychain Access and other
//! apps listing items learn nothing about the user's infrastructure; the scope lives inside the item's value.
//!
//! No `userPresence` access control: `Credential::require_presence` is an app-level gate (DES-005 B5).
//!
//! The Mac App Store edition keeps its items in the data protection keychain, under its own access group, and nowhere else
//! ([`options`]); its builds for tests on one's own Mac, which have no signature for that, in the login keychain.
//! Everywhere else items go to the user's default (login) keychain. Its ACL lets the creating application read the item without a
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
        if is_protected() {
            o.use_protected_keychain();
        }
        o
    }
}

/// Whether this program keeps its items in the data protection keychain. The Mac App Store edition does (MAS-001): only
/// programs with this app's own signature reach them there, and there is no "allow access" question. Decided when the app
/// is built and never while it runs: a keychain that refuses is an error, not a reason to take the other one (ADR-0008).
///
/// Only a build signed ad hoc for tests, which macOS doesn't let in there, is built for the login keychain.
/// `scripts/release/macos-mas.sh sign` refuses such a build by [`TEST_KEYCHAIN`].
const fn is_protected() -> bool {
    cfg!(feature = "mac-app-store") && !ADHOC
}

const ADHOC: bool = option_env!("MYXTERM_MAS_ADHOC_KEYCHAIN").is_some();

/// The mark of a test build.
const TEST_KEYCHAIN: &str = "the login keychain (a test build, not for the App Store)";

/// Where the items are, for the self-check.
pub fn place() -> &'static str {
    if is_protected() {
        "the app's own"
    } else if cfg!(feature = "mac-app-store") {
        TEST_KEYCHAIN
    } else {
        "the login keychain"
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Review MAS code R1, H3: a constant, so a question to macOS can't decide it: that doesn't compile here.
    const CHOSEN: bool = is_protected();

    #[test]
    fn the_keychain_is_chosen_when_the_app_is_built() {
        assert_eq!(CHOSEN, cfg!(feature = "mac-app-store") && !ADHOC);
        assert_eq!(
            place() == TEST_KEYCHAIN,
            cfg!(feature = "mac-app-store") && ADHOC
        );
    }
}
