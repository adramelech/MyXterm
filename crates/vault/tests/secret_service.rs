//! Linux Secret Service, for real (VAULT-001/101 on Linux): a named credential is stored, read back through the scope
//! check, and deleted, over the D-Bus session bus. CI runs it inside `dbus-run-session` with a throw-away
//! gnome-keyring unlocked by a test password (`.github/workflows/ci.yml`, job `linux`).
//!
//! Opt-in, because a developer's desktop session has a real keyring: `MYXTERM_TEST_SECRET_SERVICE=1`. Items use the
//! `.dev` service and are always deleted. `MYXTERM_TEST_EXPECT_NO_SECRET_SERVICE=1` instead checks the message a
//! Linux session without any Secret Service provider gets (CI runs it with a session bus address that leads nowhere).

#![cfg(target_os = "linux")]

use myxterm_vault::{
    Credential, CredentialStore, DEV_SERVICE, Destination, Error, Kind, Secret, SecretStore,
    platform_store, probe_platform_store, service_name,
};

fn opted_in(var: &str) -> bool {
    let on = std::env::var_os(var).as_deref() == Some(std::ffi::OsStr::new("1"));
    if !on {
        eprintln!("skipped: set {var}=1 to run against the Secret Service");
    }
    on
}

struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = platform_store().delete(&self.0);
    }
}

#[test]
fn secret_service_stores_reads_and_deletes_a_named_credential() {
    if !opted_in("MYXTERM_TEST_SECRET_SERVICE") {
        return;
    }
    assert_eq!(
        service_name(),
        DEV_SERVICE,
        "tests never touch release items"
    );
    probe_platform_store().expect("a Secret Service provider answers on the session bus");

    let dir = std::env::temp_dir().join(format!("myxterm-ss-it-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut store =
        CredentialStore::load(dir.join("credentials.toml"), platform_store()).expect("load index");

    let mut c = Credential::new("ci secret service test", Kind::Password);
    c.username = Some("ci".into());
    c.hosts = vec!["ss-test.invalid".into()];
    let id = store
        .add(c, &Secret::from_slice(b"ci-secret-service-canary"))
        .expect("store the credential in the Secret Service");
    let _cleanup = Cleanup(id.clone());

    // Read back through a fresh store and the scope check.
    let reloaded = CredentialStore::load(dir.join("credentials.toml"), platform_store())
        .expect("reload index");
    let r = reloaded
        .release_for_host(&id, "ss-test.invalid")
        .expect("release for its own host");
    assert_eq!(r.secret.expose(), b"ci-secret-service-canary");
    assert_eq!(r.username.as_deref(), Some("ci"));
    assert!(matches!(
        reloaded.release_for_host(&id, "other.invalid"),
        Err(Error::HostNotAllowed { .. })
    ));
    assert!(matches!(
        reloaded.release_to(
            &id,
            &Destination {
                user: None,
                host: "ss-test.invalid",
                encrypted: false,
                prod: false,
                exact_scope: false,
                confirmed: false,
                in_band: false,
            }
        ),
        Err(Error::Unencrypted { .. })
    ));

    // The index never holds the secret, the user or the host.
    let text = std::fs::read_to_string(dir.join("credentials.toml")).expect("index");
    for needle in ["ci-secret-service-canary", "ss-test.invalid", "\"ci\""] {
        assert!(!text.contains(needle), "{needle} leaked into the index");
    }

    assert!(store.delete(&id).expect("delete"));
    assert!(
        platform_store()
            .get(&id)
            .expect("get after delete")
            .is_none(),
        "the item is gone from the Secret Service"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_secret_service_is_a_clear_error_never_a_file() {
    if !opted_in("MYXTERM_TEST_EXPECT_NO_SECRET_SERVICE") {
        return;
    }
    let e = probe_platform_store().expect_err("no provider on this bus");
    assert!(matches!(e, Error::Unavailable(_)), "{e:?}");
    let text = e.to_string();
    for needle in [
        "no keyring service",
        "gnome-keyring",
        "KeePassXC",
        "encrypted vault",
    ] {
        assert!(text.contains(needle), "{text}");
    }
    let dir = std::env::temp_dir().join(format!("myxterm-ss-none-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut store =
        CredentialStore::load(dir.join("credentials.toml"), platform_store()).expect("load");
    let mut c = Credential::new("x", Kind::Password);
    c.hosts = vec!["h.invalid".into()];
    assert!(matches!(
        store.add(c, &Secret::from_slice(b"never-on-disk")),
        Err(Error::Unavailable(_))
    ));
    assert!(store.list().is_empty());
    // Nothing was written anywhere instead: not even the index.
    assert!(!dir.join("credentials.toml").exists());
}
