//! Stored one-time codes in the app (OTP-001): where the store is, which hosts' keys a code can be bound to, and its
//! texts. The codes themselves never come here: `myxterm_vault::otp` hands one to the sign-in broker, after a press.
//!
//! The policy lock [`POLICY`] turns all of it off: no button on a card, nothing to set up, no code released.

use myxterm_l10n::tr;
use myxterm_vault::SecretStore;
use myxterm_vault::otp::{FILE_NAME, Generator, MAX_KEYS, OtpRow, OtpStore};

pub(crate) type Store = OtpStore<Box<dyn SecretStore>>;

/// The administrator policy's id: locked = no stored one-time codes on this computer.
pub(crate) const POLICY: &str = "otp_store";

pub(crate) fn allowed() -> bool {
    crate::workspace::settings_page::Policy::current()
        .lock_of(POLICY)
        .is_none()
}

pub(crate) fn open_store() -> Result<Store, String> {
    let (dir, secrets) = crate::credentials_view::store_place()?;
    OtpStore::load(dir.join(FILE_NAME), secrets).map_err(|e| e.to_string())
}

/// The codes set up here (index only, no keychain).
pub(crate) fn rows() -> Vec<OtpRow> {
    if !allowed() {
        return Vec::new();
    }
    open_store().map_or_else(|_| Vec::new(), |s| s.list().to_vec())
}

/// Every stored code for the Credentials page, whatever the policy says: what is in the keychain can always be seen and
/// removed there (OTP_STORE_R2 S3).
pub(crate) fn listed() -> Result<Vec<OtpRow>, String> {
    Ok(open_store()?.list().to_vec())
}

/// The keys known_hosts has for `host`:`port`: what a new code is bound to. Certificate authorities don't count.
pub(crate) fn known_keys(host: &str, port: u16) -> Vec<String> {
    let Some(file) = crate::keys_view::known_hosts_path()
        .and_then(|p| myxterm_ssh::KnownHostsFile::load(&p).ok())
    else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for l in file.lines_for_host(host, port) {
        if l.marker.is_none()
            && let Ok((_, print)) = &l.key
            && !keys.contains(print)
        {
            keys.push(print.clone());
        }
    }
    keys.truncate(MAX_KEYS);
    keys
}

/// Stores the setup key typed for `to` (blocking: on the vault thread). The key goes nowhere else.
pub(crate) fn bind_blocking(
    typed: &str,
    (user, host, port): (String, String, u16),
    keys: &[String],
) -> Result<(), String> {
    if !allowed() {
        return Err(off_text().into());
    }
    let codes = Generator::parse(typed).map_err(|e| e.to_string())?;
    let _one_at_a_time = crate::vault_io::write_lock();
    open_store()?
        .bind(codes, &user, &host, port, keys)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Removes a code. The caller holds [`crate::vault_io::write_lock`].
pub(crate) fn remove_locked(id: &str) -> Result<(), String> {
    open_store()?
        .remove(id)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(crate) fn off_text() -> &'static str {
    tr!("Your administrator turned stored one-time codes off.")
}

/// What storing the second factor here means, per system (OTP_STORE_R1 M6): shown while it is set up.
pub(crate) fn risk_text() -> &'static str {
    if cfg!(target_os = "macos") {
        tr!(
            safety,
            "The setup key is kept in the macOS Keychain. This computer then holds both the password and the second factor. macOS asks before another program may read the key; a program that was allowed once can copy it and make codes for years, with no press and no trace."
        )
    } else if cfg!(windows) {
        tr!(
            safety,
            "The setup key is kept in Windows Credential Manager. This computer then holds both the password and the second factor. Any program that runs under your account can read the key there, copy it and make codes for years, with no press and no trace."
        )
    } else {
        tr!(
            safety,
            "The setup key is kept in your system's keyring. This computer then holds both the password and the second factor. While the keyring is unlocked, any program that runs under your account can read the key there, copy it and make codes for years, with no press and no trace."
        )
    }
}

/// The local time of a Unix time, for "available at".
pub(crate) fn clock_at(unix: u64) -> String {
    i64::try_from(unix)
        .ok()
        .and_then(|s| jiff::Timestamp::from_second(s).ok())
        .map(|t| {
            t.to_zoned_datetime(jiff::tz::TimeZone::system())
                .strftime("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    /// OTP_STORE_R1 M7: the proof of a press is made in one place, the sign-in card's button. Agents, runs on several
    /// hosts, multi-input and automatic sign-ins have no other way to a code.
    #[test]
    fn only_the_cards_button_makes_the_proof_of_a_press() {
        fn walk(dir: &std::path::Path, found: &mut Vec<String>) {
            for e in std::fs::read_dir(dir).expect("dir").flatten() {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if p.is_dir() {
                    if !["target", "tests", "fuzz", ".git", ".claude"].contains(&name.as_str()) {
                        walk(&p, found);
                    }
                } else if name.ends_with(".rs") {
                    let text = std::fs::read_to_string(&p).expect("source");
                    let code = text.split("#[cfg(test)]\nmod ").next().unwrap_or(&text);
                    let calls = code.matches("Pressed::by_a_person()").count();
                    for _ in 0..calls {
                        found.push(name.clone());
                    }
                }
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut found = Vec::new();
        for d in ["crates", "apps", "engines"] {
            walk(&root.join(d), &mut found);
        }
        assert_eq!(found, ["auth_card.rs"]);
    }
}
