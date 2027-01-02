//! FTP sign-in with stored and remembered passwords (VAULT_R1 §5) against the in-process plain-FTP mock server
//! (loopback only). Store-only-on-success, the "may be sent unencrypted" consent, PROD, rejected → no retry, scope =
//! one host, and a canary scan of the index file. FTPS has no TLS mock in this crate: its offer rule is unit-tested
//! in `ftp_signin.rs`; the TLS verification itself is crates/ftp's (tests there).

mod ftp_mock;

use ftp_mock::{Mock, Opts};
use myxterm_files::ftp_signin::{FtpPassword, Remember, SignInError, sign_in};
use myxterm_ftp::{Config, Security};
use myxterm_vault::{CredentialStore, Destination, Error, MemoryStore, Secret};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const PASS: &str = "pw-for-tests";

type Store = Mutex<CredentialStore<MemoryStore>>;

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup(tag: &str) -> (Mock, Config, Arc<Store>, PathBuf) {
    let mock = Mock::spawn(Opts::default());
    let dir = std::env::temp_dir().join(format!("mx-ftp-signin-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut config = Config::new("127.0.0.1", Security::Unencrypted);
    config.port = mock.addr.port();
    config.reply_timeout = Duration::from_secs(5);
    let index = dir.join("credentials.toml");
    let store = Arc::new(Mutex::new(
        CredentialStore::load(&index, MemoryStore::new()).unwrap(),
    ));
    (mock, config, store, index)
}

fn typed(pw: &str, remember: Option<Remember>) -> FtpPassword {
    FtpPassword::Typed {
        password: Secret::from_slice(pw.as_bytes()),
        remember,
    }
}

fn stored(id: &str) -> FtpPassword {
    FtpPassword::Stored {
        credential: id.into(),
        confirmed: false,
    }
}

fn remember(unencrypted: bool) -> Option<Remember> {
    Some(Remember {
        session: "ftp-1".into(),
        allow_unencrypted: unencrypted,
    })
}

fn pass_count(mock: &Mock) -> usize {
    mock.log().iter().filter(|l| l.starts_with("PASS")).count()
}

#[test]
fn plain_ftp_password_is_remembered_after_success_with_the_unencrypted_consent_scoped_to_the_host()
{
    let rt = rt();
    let (mock, config, store, index) = setup("ok");
    let signed = rt
        .block_on(sign_in(
            &config,
            "tester",
            typed(PASS, remember(true)),
            false,
            store.clone(),
        ))
        .expect("login");
    let (id, label) = rt
        .block_on(signed.to_remember.store(&store))
        .expect("ticked")
        .expect("stored");
    assert_eq!(label, format!("tester@127.0.0.1:{}", config.port));
    {
        let s = store.lock().unwrap();
        let c = s.details(&id).unwrap();
        assert_eq!(c.hosts, vec!["127.0.0.1".to_string()]);
        assert_eq!(c.username.as_deref(), Some("tester"));
        assert!(c.allow_unencrypted, "the user's explicit tick");
        assert!(!s.allows_host(&id, "127.0.0.2").unwrap());
    }
    // Never in the index file; the index only hints the flag.
    let text = std::fs::read_to_string(&index).unwrap();
    assert!(!text.contains(PASS));
    assert!(text.contains("unencrypted = true"));

    // Next sign-in with the stored credential: no typing, and the strip is told it went unencrypted.
    let next = rt
        .block_on(sign_in(
            &config,
            "ignored",
            stored(&id),
            false,
            store.clone(),
        ))
        .expect("stored login");
    assert!(next.unencrypted_credential);
    assert!(rt.block_on(next.to_remember.store(&store)).is_none());
    assert_eq!(pass_count(&mock), 2);
}

#[test]
fn a_wrong_password_is_never_remembered() {
    let rt = rt();
    let (_mock, config, store, _) = setup("wrong");
    let err = rt
        .block_on(sign_in(
            &config,
            "tester",
            typed("wrong-pw", remember(true)),
            false,
            store.clone(),
        ))
        .expect_err("530");
    assert!(
        matches!(err, SignInError::Ftp(myxterm_ftp::Error::LoginFailed(_))),
        "{err:?}"
    );
    assert!(store.lock().unwrap().list().is_empty(), "nothing stored");
    assert!(store.lock().unwrap().secrets().is_empty());
}

#[test]
fn plain_ftp_without_the_unencrypted_tick_stores_nothing_and_says_why() {
    let rt = rt();
    let (_mock, config, store, _) = setup("noconsent");
    let signed = rt
        .block_on(sign_in(
            &config,
            "tester",
            typed(PASS, remember(false)),
            false,
            store.clone(),
        ))
        .expect("login works");
    let why = rt
        .block_on(signed.to_remember.store(&store))
        .expect("ticked")
        .expect_err("not stored");
    assert!(why.contains("May be sent unencrypted"), "{why}");
    assert!(store.lock().unwrap().list().is_empty());
}

#[test]
fn prod_never_remembers_or_releases_over_plain_ftp() {
    let rt = rt();
    let (mock, config, store, _) = setup("prod");
    let signed = rt
        .block_on(sign_in(
            &config,
            "tester",
            typed(PASS, remember(true)),
            true,
            store.clone(),
        ))
        .expect("login works");
    let why = rt
        .block_on(signed.to_remember.store(&store))
        .expect("ticked")
        .expect_err("PROD");
    assert!(why.contains("PROD"), "{why}");
    assert!(store.lock().unwrap().list().is_empty());

    // A flagged credential exists from elsewhere: still never sent to a PROD session over plain FTP.
    let id = {
        let mut s = store.lock().unwrap();
        s.remember(
            &myxterm_vault::Remember {
                label: "x",
                username: Some("tester"),
                host: "127.0.0.1",
                allow_unencrypted: true,
            },
            &Secret::from_slice(PASS.as_bytes()),
        )
        .unwrap()
    };
    let before = pass_count(&mock);
    let err = rt
        .block_on(sign_in(&config, "tester", stored(&id), true, store.clone()))
        .expect_err("refused");
    assert!(
        matches!(
            err,
            SignInError::Vault(Error::Unencrypted { prod: true, .. })
        ),
        "{err:?}"
    );
    assert_eq!(pass_count(&mock), before, "nothing was sent");
}

#[test]
fn a_credential_without_the_flag_is_never_sent_over_plain_ftp() {
    let rt = rt();
    let (mock, config, store, _) = setup("noflag");
    let id = store
        .lock()
        .unwrap()
        .remember(
            &myxterm_vault::Remember {
                label: "ssh only",
                username: Some("tester"),
                host: "127.0.0.1",
                allow_unencrypted: false,
            },
            &Secret::from_slice(PASS.as_bytes()),
        )
        .unwrap();
    let err = rt
        .block_on(sign_in(
            &config,
            "tester",
            stored(&id),
            false,
            store.clone(),
        ))
        .expect_err("refused");
    assert!(matches!(
        err,
        SignInError::Vault(Error::Unencrypted { prod: false, .. })
    ));
    assert_eq!(pass_count(&mock), 0, "the server never saw a password");
}

#[test]
fn a_rejected_stored_password_is_marked_and_never_retried() {
    let rt = rt();
    let (mock, config, store, _) = setup("rejected");
    let id = store
        .lock()
        .unwrap()
        .remember(
            &myxterm_vault::Remember {
                label: "stale",
                username: Some("tester"),
                host: "127.0.0.1",
                allow_unencrypted: true,
            },
            &Secret::from_slice(b"stale-password"),
        )
        .unwrap();
    let err = rt
        .block_on(sign_in(
            &config,
            "tester",
            stored(&id),
            false,
            store.clone(),
        ))
        .expect_err("530");
    assert!(matches!(err, SignInError::StoredRejected { .. }), "{err:?}");
    assert!(!err.to_string().contains("stale-password"));
    assert!(store.lock().unwrap().is_rejected(&id));
    assert_eq!(pass_count(&mock), 1);
    // The next attempt doesn't even reach the server.
    let err = rt
        .block_on(sign_in(
            &config,
            "tester",
            stored(&id),
            false,
            store.clone(),
        ))
        .expect_err("still rejected");
    assert!(
        matches!(err, SignInError::Vault(Error::Rejected(_))),
        "{err:?}"
    );
    assert_eq!(pass_count(&mock), 1, "never re-sent");
}

#[test]
fn a_remembered_ftp_credential_is_scoped_to_exactly_that_host() {
    let rt = rt();
    let (_mock, config, store, _) = setup("scope");
    let signed = rt
        .block_on(sign_in(
            &config,
            "tester",
            typed(PASS, remember(true)),
            false,
            store.clone(),
        ))
        .expect("login");
    let (id, _) = rt
        .block_on(signed.to_remember.store(&store))
        .unwrap()
        .unwrap();
    let s = store.lock().unwrap();
    for (host, ok) in [
        ("127.0.0.1", true),
        ("127.0.0.10", false),
        ("localhost", false),
    ] {
        let r = s.release_to(
            &id,
            &Destination {
                user: None,
                host,
                encrypted: false,
                prod: false,
                exact_scope: false,
                confirmed: false,
                in_band: false,
            },
        );
        assert_eq!(r.is_ok(), ok, "{host}");
    }
}

/// "Confirm before use" (security review FTP_APP_R1 MUST-1): without a person's yes nothing reaches the server; with it
/// the login works, but nothing is kept to sign in once more by itself.
#[test]
fn a_credential_that_asks_before_each_use_is_not_sent_unless_confirmed() {
    let rt = rt();
    let (mock, config, store, _) = setup("presence");
    let id = {
        let mut s = store.lock().unwrap();
        let mut c = myxterm_vault::Credential::new("guarded", myxterm_vault::Kind::Password);
        c.username = Some("tester".into());
        c.hosts = vec!["127.0.0.1".into()];
        c.allow_unencrypted = true;
        c.require_presence = true;
        s.add(c, &Secret::from_slice(PASS.as_bytes())).unwrap()
    };
    let go = |confirmed| {
        rt.block_on(sign_in(
            &config,
            "tester",
            FtpPassword::Stored {
                credential: id.clone(),
                confirmed,
            },
            false,
            store.clone(),
        ))
    };
    let err = go(false).expect_err("nobody agreed");
    assert!(matches!(err, SignInError::NotConfirmed), "{err:?}");
    assert!(mock.log().is_empty(), "{:?}", mock.log());
    let signed = go(true).expect("agreed");
    assert!(signed.credentials.is_none(), "not sent again by itself");
    assert_eq!(pass_count(&mock), 1);
    assert!(
        matches!(go(false), Err(SignInError::NotConfirmed)),
        "each use"
    );
    assert_eq!(pass_count(&mock), 1);
}
