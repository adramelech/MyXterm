//! Engine tests against an in-process russh server: host-key policy, broker call order and limits, auth order, jump
//! chains, channels, forwards and cleanup. They run everywhere (no Docker, no network beyond loopback).

mod support;

use myxterm_ssh::{
    AgentSource, Answer, AuthMethods, ChannelEvent, ConnectConfig, Error, HopConfig, HostKeyStatus,
    KeyFileProblem, KnownHosts, LocalForward, Notice, PromptKind, PromptKindTag, Pty,
    ReplaceOutcome, ReplacedHost, Secret, connect,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USER: &str = "tester";

fn cfg(server: &TestServer, known_hosts: &Path) -> ConnectConfig {
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", server.port(), USER),
        vec![known_hosts.to_path_buf()],
    );
    // Never touch the developer's real agent from tests.
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    c
}

fn trust(known_hosts: &Path, server: &TestServer) {
    KnownHosts::add(
        known_hosts,
        "127.0.0.1",
        server.port(),
        &server.host_key,
        false,
    )
    .unwrap();
}

fn password_server(pw: &str) -> TestServer {
    TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some(pw.into()),
            ..Default::default()
        },
    )
}

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    (d, kh)
}

/// Issue #555: a server that looks up the client's name before its first answer may take longer over the sign-in than a
/// connection may take to come up; only one that never answers runs into the sign-in's own limit.
#[tokio::test]
async fn a_server_that_is_slow_to_answer_the_sign_in_gets_the_time() {
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw1".into()),
            first_answer_after: Some(Duration::from_millis(2500)),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let mut c = cfg(&server, &kh);
    assert_eq!(c.sign_in_timeout, myxterm_ssh::SIGN_IN_TIMEOUT);
    c.timeout = Duration::from_secs(2);
    let conn = connect(c.clone(), ScriptBroker::new(vec![password("pw1")])).await;
    conn.expect("signed in").disconnect().await;

    c.timeout = Duration::from_millis(1500);
    c.sign_in_timeout = Duration::from_millis(500);
    let e = connect(c, ScriptBroker::new(vec![])).await.err();
    assert!(
        matches!(
            e,
            Some(Error::Timeout {
                phase: "authentication",
                timeout,
                ..
            }) if timeout == Duration::from_millis(1500)
        ),
        "the longer of the two counts: {e:?}"
    );
}

#[tokio::test]
async fn unknown_host_key_is_asked_first_and_not_persisted() {
    let server = password_server("pw1");
    let (_d, kh) = tmp();
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let conn = connect(cfg(&server, &kh), broker.clone()).await.unwrap();

    let seen = broker.seen();
    assert_eq!(seen.len(), 2);
    match &seen[0].kind {
        PromptKind::HostKey {
            fingerprint,
            algorithm,
            authority,
        } => {
            assert_eq!(*authority, None);
            assert_eq!(fingerprint, &server.host_key.fingerprint());
            assert_eq!(algorithm, "ssh-ed25519");
        }
        other => panic!("host key must be asked first, got {other:?}"),
    }
    // What the host-key card reads: the key isn't verified, and "first use" is only said of the questions after it.
    assert_eq!(seen[0].host_key_status, None);
    assert!(!seen[0].host_key_first_use);
    assert_eq!(seen[1].kind, PromptKind::Password);
    assert!(
        seen[1].host_key_first_use,
        "vault must learn this was a first use"
    );
    assert!(seen[1].hop.is_target());
    assert_eq!(seen[1].hop.port, server.port());

    // Accepting connects once; nothing was written.
    assert!(!kh.exists());
    let new: Vec<_> = conn.new_host_keys().collect();
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].host_key, server.host_key);

    // Persisting is a separate explicit call; afterwards no host-key prompt.
    KnownHosts::add(
        &kh,
        &new[0].label.host,
        new[0].label.port,
        &new[0].host_key,
        true,
    )
    .unwrap();
    drop(conn);
    let broker2 = ScriptBroker::new(vec![password("pw1")]);
    let conn2 = connect(cfg(&server, &kh), broker2.clone()).await.unwrap();
    assert_eq!(broker2.kinds(), vec![(0, PromptKindTag::Password)]);
    assert!(!broker2.seen()[0].host_key_first_use);
    assert_eq!(conn2.hops()[0].host_key_status, HostKeyStatus::Known);
}

#[tokio::test]
async fn rejecting_unknown_host_key_sends_nothing() {
    let server = password_server("pw1");
    let (_d, kh) = tmp();
    let broker = ScriptBroker::new(vec![(PromptKindTag::HostKey, Answer::Cancel)]);
    let err = connect(cfg(&server, &kh), broker.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Cancelled { .. }), "{err}");
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::HostKey)]);
    assert_eq!(server.count("auth:"), 0, "{:?}", server.events());
}

#[tokio::test]
async fn changed_host_key_is_refused_before_any_prompt_or_auth() {
    let server = password_server("pw1");
    let (_d, kh) = tmp();
    let other = host_key_of(&ed25519(99));
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &other, false).unwrap();
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let err = connect(cfg(&server, &kh), broker.clone())
        .await
        .unwrap_err();
    match &err {
        Error::HostKeyChanged {
            expected, got, hop, ..
        } => {
            assert_eq!(expected, &other.fingerprint());
            assert_eq!(got, &server.host_key.fingerprint());
            assert!(hop.is_target());
        }
        e => panic!("expected HostKeyChanged, got {e}"),
    }
    assert_eq!(err.category(), "host-key");
    assert!(
        broker.seen().is_empty(),
        "no prompt at all on a changed key"
    );
    assert_eq!(server.count("auth:"), 0, "no auth request on a changed key");
}

/// The host key a `HostKeyChanged` carries, and the hop it is for.
fn presented(e: Error) -> (myxterm_ssh::HopLabel, myxterm_ssh::HostKey) {
    match e {
        Error::HostKeyChanged {
            hop,
            presented: Some(k),
            ..
        } => (*hop, *k),
        e => panic!("expected HostKeyChanged with the presented key, got {e}"),
    }
}

/// HOST_KEY_REPLACE_R1 tests 9 and 10: Changed, replace, the reconnect is accepted but not "verified before" (no
/// stored password), the connection after it is; and a key swapped again is Changed again.
#[tokio::test]
async fn a_replaced_key_is_trusted_but_gets_no_stored_password_on_the_first_connection() {
    let server = password_server("pw1");
    let port = server.port();
    let (_d, kh) = tmp();
    let old = host_key_of(&ed25519(99));
    KnownHosts::add(&kh, "127.0.0.1", port, &old, false).unwrap();
    let c = cfg(&server, &kh);
    let broker = ScriptBroker::new(vec![]);
    let (hop, key) = presented(connect(c.clone(), broker).await.unwrap_err());
    assert_eq!(key, server.host_key);
    let plan = KnownHosts::plan_replace(&c.known_hosts, &hop.host, hop.port, &key).unwrap();
    assert_eq!(
        KnownHosts::replace(&plan.path, &hop.host, hop.port, &plan.seen, &key, false).unwrap(),
        ReplaceOutcome::Replaced
    );

    let mut first = c.clone();
    first.replaced_host_keys = vec![ReplacedHost {
        host: hop.host.clone(),
        port: hop.port,
    }];
    let broker = ScriptBroker::new(vec![password("pw1")]);
    let conn = connect(first, broker.clone()).await.unwrap();
    let seen = broker.seen();
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);
    assert_eq!(seen[0].host_key_status, Some(HostKeyStatus::JustReplaced));
    assert!(seen[0].host_key_first_use);
    assert!(!seen[0].may_release_stored_secret());
    assert!(!seen[0].may_release_own_secret());
    assert!(!seen[0].may_answer_with_stored_secret());
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::JustReplaced);
    assert_eq!(conn.new_host_keys().count(), 0, "already recorded");
    drop(conn);

    let broker = ScriptBroker::new(vec![password("pw1")]);
    let conn = connect(c.clone(), broker.clone()).await.unwrap();
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Known);
    assert!(broker.seen()[0].may_release_stored_secret());
    drop(conn);

    // The same address presents a third key: Changed again, whatever the caller says about a replace.
    drop(server);
    let third = TestServer::start(
        42,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw1".into()),
            port: Some(port),
            ..Default::default()
        },
    );
    let mut again = c;
    again.replaced_host_keys = vec![ReplacedHost {
        host: "127.0.0.1".into(),
        port,
    }];
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let (_, key) = presented(connect(again, broker.clone()).await.unwrap_err());
    assert_eq!(key, third.host_key);
    assert!(broker.seen().is_empty());
    assert_eq!(third.count("auth:"), 0);
}

/// HOST_KEY_REPLACE_R1 test 9: a changed jump host's replace touches the jump host's line only.
#[tokio::test]
async fn replacing_a_changed_jump_host_leaves_the_targets_line_alone() {
    let target = password_server("target-pw");
    let jump = TestServer::start(
        6,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("jump-pw".into()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &target);
    let target_line = std::fs::read_to_string(&kh).unwrap();
    let old = host_key_of(&ed25519(77));
    KnownHosts::add(&kh, "127.0.0.1", jump.port(), &old, false).unwrap();
    let mut c = cfg(&target, &kh).with_jump(HopConfig::new("127.0.0.1", jump.port(), "outer"));
    let (hop, key) = presented(
        connect(c.clone(), ScriptBroker::new(vec![]))
            .await
            .unwrap_err(),
    );
    assert_eq!((hop.index, hop.port), (0, jump.port()));
    let plan = KnownHosts::plan_replace(&c.known_hosts, &hop.host, hop.port, &key).unwrap();
    KnownHosts::replace(&kh, &hop.host, hop.port, &plan.seen, &key, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(&kh).unwrap(),
        format!(
            "{target_line}[127.0.0.1]:{} {}\n",
            jump.port(),
            jump.host_key.to_openssh()
        )
    );
    // The whole chain again: only the jump hop counts as just replaced.
    c.replaced_host_keys = vec![ReplacedHost {
        host: hop.host,
        port: hop.port,
    }];
    let broker = ScriptBroker::new(vec![password("jump-pw"), password("target-pw")]);
    let conn = connect(c, broker.clone()).await.unwrap();
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::JustReplaced);
    assert_eq!(conn.hops()[1].host_key_status, HostKeyStatus::Known);
    let seen = broker.seen();
    assert!(!seen[0].may_release_own_secret());
    assert!(seen[1].may_release_stored_secret());
}

/// REG-063 (BUG-001): a known_hosts that exists but can't be read refuses the connection with "could not read
/// known_hosts"; it is never taken as "no hosts known", which would turn a pinned (or changed) host into a first-use
/// question. Nothing is asked and nothing is sent.
#[tokio::test]
async fn unreadable_known_hosts_refuses_instead_of_first_use() {
    let server = password_server("pw1");
    let (d, kh) = tmp();
    // The real file pins a different key (so this host is Changed if it could be read), followed by an unreadable file.
    let other = host_key_of(&ed25519(98));
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &other, false).unwrap();
    let folder = d.path().join("known_hosts2");
    std::fs::create_dir(&folder).unwrap();
    let undecodable = d.path().join("known_hosts3");
    std::fs::write(&undecodable, b"127.0.0.1 \xff\xfe\n").unwrap();
    for bad in [folder, undecodable] {
        let mut c = cfg(&server, &kh);
        c.known_hosts = vec![bad.clone(), kh.clone()];
        let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
        let err = connect(c, broker.clone()).await.unwrap_err();
        assert!(matches!(err, Error::KnownHosts { .. }), "{bad:?}: {err}");
        assert!(
            err.to_string().contains("could not read known_hosts"),
            "{err}"
        );
        assert!(broker.seen().is_empty(), "no first-use question: {bad:?}");
        assert_eq!(server.count("auth:"), 0, "{:?}", server.events());
    }
}

#[tokio::test]
async fn a_revoked_host_key_is_refused() {
    let server = password_server("pw1");
    let (_d, kh) = tmp();
    std::fs::write(
        &kh,
        format!("@revoked * {}\n", server.host_key.to_openssh()),
    )
    .unwrap();
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let err = connect(cfg(&server, &kh), broker.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::HostKeyRevoked { .. }), "{err}");
    assert!(broker.seen().is_empty());
    assert_eq!(server.count("auth:"), 0);
}

#[tokio::test]
async fn wrong_password_is_never_retried_by_default() {
    let server = password_server("right");
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let broker = ScriptBroker::new(vec![password("wrong"), password("right")]);
    let err = connect(cfg(&server, &kh), broker.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);
    assert_eq!(server.count("auth:password"), 1, "{:?}", server.events());
}

#[tokio::test]
async fn retry_only_when_broker_opts_in_and_bounded() {
    let server = password_server("right");
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let broker = ScriptBroker::with_retry(vec![password("wrong"), password("right")]);
    connect(cfg(&server, &kh), broker.clone()).await.unwrap();
    let attempts: Vec<u32> = broker.seen().iter().map(|p| p.attempt).collect();
    assert_eq!(attempts, vec![1, 2]);
    assert_eq!(server.count("auth:password"), 2);

    // Even an always-retry broker gets at most MAX_ATTEMPTS prompts.
    let broker = ScriptBroker::with_retry(vec![
        password("a"),
        password("b"),
        password("c"),
        password("d"),
    ]);
    let _ = connect(cfg(&server, &kh), broker.clone())
        .await
        .unwrap_err();
    assert_eq!(broker.seen().len(), myxterm_ssh::MAX_ATTEMPTS as usize);
}

#[tokio::test]
async fn cancel_at_password_aborts_with_nothing_sent() {
    let server = password_server("pw");
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let broker = ScriptBroker::new(vec![]); // answers Cancel
    let err = connect(cfg(&server, &kh), broker.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Cancelled { .. }), "{err}");
    assert_eq!(server.count("auth:password"), 0);
}

#[tokio::test]
async fn keyboard_interactive_rounds_are_unverified_and_one_attempt() {
    let server = TestServer::start(
        2,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![
                ("Verification code: ".into(), "123456".into()),
                ("Password: ".into(), "kbd-pw".into()),
            ],
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let r = |s: &str| {
        (
            PromptKindTag::KeyboardInteractive,
            Answer::Responses(vec![Secret::new(s)]),
        )
    };
    let broker = ScriptBroker::new(vec![r("123456"), r("kbd-pw")]);
    connect(cfg(&server, &kh), broker.clone()).await.unwrap();
    let seen = broker.seen();
    assert_eq!(seen.len(), 2);
    for (p, expected) in seen.iter().zip(["Verification code: ", "Password: "]) {
        match &p.kind {
            PromptKind::KeyboardInteractive { prompts, name, .. } => {
                assert_eq!(prompts.len(), 1);
                assert_eq!(prompts[0].text.as_str(), expected);
                assert!(!prompts[0].echo);
                assert_eq!(name.as_str(), "test-kbd");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(p.attempt, 1, "rounds of one attempt are not retries");
    }
}

/// The menu of the #359 report (a 4-item choice of how the code is sent).
const MENU: &str = "Select how you want to receive the verification code: 1. SMS and email 2. SMS 3. Email 4. Authenticator app: ";

/// #359: a server that needs password, then a menu, then a code through keyboard-interactive, and also advertises
/// `password` (which it refuses: the plain method can't do the second factor). Keyboard-interactive is tried first
/// when both are offered, as OpenSSH and PuTTY do, so the plain password is never sent and every round is asked:
/// the password hidden, the menu visible, the code hidden, all in one attempt.
#[tokio::test]
async fn keyboard_interactive_before_password_when_both_are_offered() {
    let server = TestServer::start(
        2,
        ServerOpts {
            methods: vec![MethodKind::Password, MethodKind::KeyboardInteractive],
            // The plain password method refuses everything, as on the reporter's server.
            password: None,
            kbd_rounds: vec![
                ("Password: ".into(), "kbd-pw".into()),
                (MENU.into(), "4".into()),
                ("Verification code: ".into(), "123456".into()),
            ],
            kbd_echo_rounds: vec![1],
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let r = |s: &str| {
        (
            PromptKindTag::KeyboardInteractive,
            Answer::Responses(vec![Secret::new(s)]),
        )
    };
    let broker = ScriptBroker::new(vec![r("kbd-pw"), r("4"), r("123456"), password("kbd-pw")]);
    connect(cfg(&server, &kh), broker.clone()).await.unwrap();
    assert_eq!(server.count("auth:password"), 0, "{:?}", server.events());
    assert_eq!(server.count("kbd:start"), 1);
    let seen = broker.seen();
    assert_eq!(seen.len(), 3, "{:?}", broker.kinds());
    for (p, (text, echo)) in seen.iter().zip([
        ("Password: ", false),
        (MENU, true),
        ("Verification code: ", false),
    ]) {
        match &p.kind {
            PromptKind::KeyboardInteractive { prompts, .. } => {
                assert_eq!(prompts.len(), 1);
                assert_eq!(prompts[0].text.as_str(), text);
                assert_eq!(prompts[0].echo, echo, "{text}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(p.attempt, 1);
    }

    // Order, also when keyboard-interactive fails: it is tried first, then the password method still is.
    let both = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::Password, MethodKind::KeyboardInteractive],
            password: Some("pw".into()),
            kbd_rounds: vec![("Password: ".into(), "not-this".into())],
            ..Default::default()
        },
    );
    trust(&kh, &both);
    let broker = ScriptBroker::new(vec![r("wrong"), password("pw")]);
    connect(cfg(&both, &kh), broker.clone()).await.unwrap();
    let events = both.events();
    let kbd = events.iter().position(|e| e == "kbd:start").unwrap();
    let pw = events
        .iter()
        .position(|e| e.starts_with("auth:password"))
        .unwrap();
    assert!(kbd < pw, "{events:?}");
    assert_eq!(
        broker.kinds(),
        vec![
            (0, PromptKindTag::KeyboardInteractive),
            (0, PromptKindTag::Password)
        ]
    );
}

/// Fable M4: a keyboard-interactive attempt that ends before any question (the server refuses it at once) falls
/// through to the password method, which is still asked.
#[tokio::test]
async fn keyboard_interactive_without_a_question_falls_through_to_password() {
    let server = TestServer::start(
        4,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive, MethodKind::Password],
            password: Some("pw".into()),
            kbd_rounds: vec![],
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let broker = ScriptBroker::new(vec![password("pw")]);
    let conn = connect(cfg(&server, &kh), broker.clone()).await.unwrap();
    assert_eq!(conn.hops()[0].authenticated_with, "password");
    assert_eq!(server.count("kbd:no-question"), 1);
    assert_eq!(server.count("auth:password:tester:ok"), 1);
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);
}

#[tokio::test]
async fn auth_order_key_file_before_password_and_only_offered_methods() {
    let client_key = ed25519(10);
    let server = TestServer::start(
        3,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("pw".into()),
            accepted_key: Some(client_key.public_key().clone()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let key_path = write_key(d.path(), "id_test", &client_key);
    let mut c = cfg(&server, &kh);
    c.target = c
        .target
        .with_identity_file(d.path().join("missing_key"))
        .with_identity_file(&key_path);
    let broker = ScriptBroker::new(vec![password("pw")]);
    connect(c, broker.clone()).await.unwrap();
    assert!(
        broker.seen().is_empty(),
        "key auth succeeded; password never asked"
    );
    assert_eq!(server.count("auth:publickey:tester:ok"), 1);
    assert_eq!(server.count("auth:password"), 0);

    // A password-only server is never offered the key, and a disabled method is never asked.
    let pw_server = password_server("pw");
    trust(&kh, &pw_server);
    let mut c = cfg(&pw_server, &kh);
    c.target = c
        .target
        .with_identity_file(&key_path)
        .with_methods(AuthMethods {
            password: false,
            ..AuthMethods::default()
        });
    let broker = ScriptBroker::new(vec![password("pw")]);
    let err = connect(c, broker.clone()).await.unwrap_err();
    assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    assert!(broker.seen().is_empty());
    assert_eq!(pw_server.count("auth:publickey"), 0);
}

fn key_and_password_server(seed: u8) -> TestServer {
    TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("pw".into()),
            accepted_key: Some(ed25519(99).public_key().clone()),
            ..Default::default()
        },
    )
}

fn key_file_notices(broker: &ScriptBroker) -> Vec<(String, KeyFileProblem)> {
    broker
        .notices()
        .into_iter()
        .filter_map(|(_, n)| match n {
            Notice::KeyFileUnavailable { name, problem } => Some((name, problem)),
            _ => None,
        })
        .collect()
}

/// BUG-056: a configured key file that is missing or unreadable is reported (notice before the password prompt, and
/// in the attempted-methods list), by file name only.
#[tokio::test]
async fn missing_configured_key_file_is_reported_before_the_password() {
    let server = key_and_password_server(4);
    let (d, kh) = tmp();
    trust(&kh, &server);
    let missing = d.path().join("mxqa_ed25519");
    let unreadable = d.path().join("a_folder_key");
    std::fs::create_dir(&unreadable).unwrap();
    let mut c = cfg(&server, &kh);
    c.target = c
        .target
        .with_identity_file(&missing)
        .with_identity_file(&unreadable);
    let broker = ScriptBroker::new(vec![password("pw")]);
    connect(c, broker.clone()).await.unwrap();
    assert_eq!(
        key_file_notices(&broker),
        vec![
            ("mxqa_ed25519".to_string(), KeyFileProblem::NotFound),
            ("a_folder_key".to_string(), KeyFileProblem::Unreadable),
        ]
    );
    for (_, n) in broker.notices() {
        let text = format!("{n:?}");
        assert!(
            !text.contains(&*d.path().to_string_lossy()),
            "no full path in notices: {text}"
        );
    }
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);

    // Nothing else to try: the failure lists the key and why.
    let mut c = cfg(&server, &kh);
    c.target = c
        .target
        .with_identity_file(&missing)
        .with_methods(AuthMethods {
            password: false,
            keyboard_interactive: false,
            ..AuthMethods::default()
        });
    match connect(c, ScriptBroker::new(vec![])).await.unwrap_err() {
        Error::AuthFailed { tried, .. } => {
            assert!(
                tried.contains("key mxqa_ed25519 (file not found)"),
                "{tried}"
            );
        }
        other => panic!("{other}"),
    }
}

/// BUG-056: OpenSSH's default identities stay silent when missing, and one configured explicitly is not offered twice.
#[tokio::test]
async fn missing_default_identity_stays_silent() {
    let server = key_and_password_server(5);
    let (d, kh) = tmp();
    trust(&kh, &server);
    let mut c = cfg(&server, &kh);
    c.target.default_identity_files = vec![d.path().join("id_ed25519"), d.path().join("id_rsa")];
    let broker = ScriptBroker::new(vec![password("pw")]);
    connect(c, broker.clone()).await.unwrap();
    assert!(
        key_file_notices(&broker).is_empty(),
        "{:?}",
        broker.notices()
    );
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);

    let mut c = cfg(&server, &kh);
    c.target.default_identity_files = vec![d.path().join("id_ed25519")];
    c.target = c
        .target
        .with_identity_file(d.path().join("id_ed25519"))
        .with_methods(AuthMethods {
            password: false,
            keyboard_interactive: false,
            ..AuthMethods::default()
        });
    let broker = ScriptBroker::new(vec![]);
    match connect(c, broker.clone()).await.unwrap_err() {
        Error::AuthFailed { tried, .. } => {
            assert_eq!(tried, "key id_ed25519 (file not found)", "reported once");
        }
        other => panic!("{other}"),
    }
    assert_eq!(key_file_notices(&broker).len(), 1);
}

#[tokio::test]
async fn encrypted_key_passphrase_comes_from_broker_once() {
    // Uses the system ssh-keygen to make an encrypted key (no key material in the repo). Skips if unavailable.
    let (d, kh) = tmp();
    let key_path = d.path().join("id_enc");
    let ok = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "correct horse", "-C", "", "-f"])
        .arg(&key_path)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        eprintln!("SKIP: ssh-keygen not available");
        return;
    }
    let pubkey = russh::keys::load_public_key(key_path.with_extension("pub")).unwrap();
    let server = TestServer::start(
        4,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(pubkey.clone()),
            ..Default::default()
        },
    );
    trust(&kh, &server);
    let pass = |s: &str| (PromptKindTag::KeyPassphrase, Answer::Secret(Secret::new(s)));

    let mut c = cfg(&server, &kh);
    c.target = c.target.with_identity_file(&key_path);
    let broker = ScriptBroker::new(vec![pass("correct horse")]);
    connect(c.clone(), broker.clone()).await.unwrap();
    let seen = broker.seen();
    assert_eq!(seen.len(), 1);
    match &seen[0].kind {
        PromptKind::KeyPassphrase { path, fingerprint } => {
            assert_eq!(path, &key_path);
            assert_eq!(
                fingerprint.as_deref(),
                Some(
                    pubkey
                        .fingerprint(russh::keys::HashAlg::Sha256)
                        .to_string()
                        .as_str()
                )
            );
        }
        other => panic!("{other:?}"),
    }

    let broker = ScriptBroker::new(vec![pass("wrong"), pass("correct horse")]);
    let err = connect(c, broker.clone()).await.unwrap_err();
    assert!(matches!(err, Error::WrongPassphrase { .. }), "{err}");
    assert_eq!(
        broker.seen().len(),
        1,
        "wrong passphrase not retried without opt-in"
    );
}

/// An encrypted PuTTY key asks for its passphrase like an OpenSSH one (it was skipped as "unsupported format"): format 3
/// and 2, Ed25519 and RSA. A plain one asks nothing.
#[tokio::test]
async fn encrypted_ppk_keys_ask_for_their_passphrase() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/ppk");
    for (n, (file, encrypted)) in [
        ("id_ed25519.ppk", false),
        ("id_ed25519_enc.ppk", true),
        ("id_rsa_3072_enc.ppk", true),
        ("id_rsa_3072_enc.ppk2", true),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        let key = russh::keys::decode_secret_key(&text, encrypted.then_some("123")).unwrap();
        let public = key.public_key().clone();
        let server = TestServer::start(
            40 + n as u8,
            ServerOpts {
                methods: vec![MethodKind::PublicKey],
                accepted_key: Some(public.clone()),
                ..Default::default()
            },
        );
        let (_d, kh) = tmp();
        trust(&kh, &server);
        let pass = |s: &str| (PromptKindTag::KeyPassphrase, Answer::Secret(Secret::new(s)));
        let mut c = cfg(&server, &kh);
        c.target = c.target.with_identity_file(&path);
        let broker = ScriptBroker::new(if encrypted { vec![pass("123")] } else { vec![] });
        connect(c.clone(), broker.clone())
            .await
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let seen = broker.seen();
        assert_eq!(seen.len(), usize::from(encrypted), "{file}");
        if !encrypted {
            continue;
        }
        let PromptKind::KeyPassphrase { fingerprint, .. } = &seen[0].kind else {
            panic!("{file}: {:?}", seen[0].kind);
        };
        let want = public.fingerprint(russh::keys::HashAlg::Sha256).to_string();
        assert_eq!(fingerprint.as_deref(), Some(want.as_str()), "{file}");

        let broker = ScriptBroker::new(vec![pass("wrong")]);
        let err = connect(c.clone(), broker).await.unwrap_err();
        assert!(
            matches!(err, Error::WrongPassphrase { .. }),
            "{file}: {err}"
        );

        // Nobody is at the pane: not asked.
        c.unattended = true;
        let broker = ScriptBroker::new(vec![]);
        let err = connect(c, broker.clone()).await.unwrap_err();
        assert!(broker.seen().is_empty(), "{file}: {err}");
    }
}

#[tokio::test]
async fn jump_chain_verifies_and_labels_every_hop() {
    let target_key = ed25519(20);
    let target = TestServer::start(
        5,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("target-pw".into()),
            accepted_key: Some(target_key.public_key().clone()),
            ..Default::default()
        },
    );
    let jump = TestServer::start(
        6,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("jump-pw".into()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    // Only the jump host is known; the target's key is unknown and must be asked for, labelled as the target.
    trust(&kh, &jump);
    let key_path = write_key(d.path(), "id_target", &target_key);
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", target.port(), "inner").with_identity_file(&key_path),
        vec![kh.clone()],
    )
    .with_jump(HopConfig::new("127.0.0.1", jump.port(), "outer"));
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);

    let broker = ScriptBroker::new(vec![password("jump-pw"), accept_host()]);
    let conn = connect(c.clone(), broker.clone()).await.unwrap();
    assert_eq!(
        broker.kinds(),
        vec![(0, PromptKindTag::Password), (1, PromptKindTag::HostKey)]
    );
    let seen = broker.seen();
    assert!(!seen[0].hop.is_target());
    assert_eq!(seen[0].hop.user, "outer");
    assert!(seen[1].hop.is_target());
    assert_eq!(conn.hops().len(), 2);
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Known);
    assert_eq!(conn.hops()[1].host_key, target.host_key);
    // The jump host carried the hop; the target never saw the jump password.
    assert_eq!(
        jump.count(&format!("direct-tcpip:127.0.0.1:{}", target.port())),
        1
    );
    assert_eq!(target.count("auth:password"), 0);
    assert_eq!(jump.count("auth:password:outer:ok"), 1);

    let out = conn.exec_output(&["hostname"], 1 << 16).await.unwrap();
    assert_eq!(out.stdout, b"ran: hostname\n");
    assert_eq!(target.count("exec:hostname"), 1);
    assert_eq!(jump.count("exec:"), 0);
    drop(conn);

    // A changed target key behind a good jump host: refused, labelled with the target hop.
    let (_d2, kh2) = tmp();
    trust(&kh2, &jump);
    KnownHosts::add(
        &kh2,
        "127.0.0.1",
        target.port(),
        &host_key_of(&ed25519(77)),
        false,
    )
    .unwrap();
    c.known_hosts = vec![kh2];
    let broker = ScriptBroker::new(vec![password("jump-pw"), accept_host()]);
    match connect(c, broker.clone()).await.unwrap_err() {
        Error::HostKeyChanged { hop, .. } => assert_eq!(hop.index, 1),
        e => panic!("{e}"),
    }
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);
}

async fn key_server(seed: u8) -> (TestServer, ConnectConfig, tempfile::TempDir) {
    let client_key = ed25519(seed + 100);
    let server = TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(client_key.public_key().clone()),
            banner: Some("Authorized use only\n".into()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let key_path = write_key(d.path(), "id", &client_key);
    let mut c = cfg(&server, &kh);
    c.target = c.target.with_identity_file(key_path);
    (server, c, d)
}

/// SSH-103: between the terminal and the shell, or the command; without an answer from the server.
#[tokio::test]
async fn variables_go_before_the_shell() {
    let (server, c, _d) = key_server(7).await;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let env = vec![
        ("LANG".to_string(), "de_DE.UTF-8".to_string()),
        ("A".to_string(), "x=y z".to_string()),
    ];
    let pty = || Pty::new("xterm", 80, 24).with_env(env.clone());
    let _shell = conn.open_shell(pty()).await.unwrap();
    let _command = conn.open_command(pty(), "true").await.unwrap();
    let ev: Vec<String> = (server.events().into_iter())
        .filter(|e| {
            ["pty:", "env:", "shell", "exec:"]
                .iter()
                .any(|p| e.starts_with(p))
        })
        .collect();
    let (first, second) = ev.split_at(4);
    let sent = ["pty:xterm:80x24", "env:LANG=de_DE.UTF-8", "env:A=x=y z"];
    assert_eq!(first[..3], sent);
    assert_eq!(first[3], "shell");
    assert_eq!(second[..3], sent);
    assert!(second[3].starts_with("exec:"), "{ev:?}");
}

#[tokio::test]
async fn shell_echo_resize_exec_and_missing_sftp() {
    let (server, c, _d) = key_server(7).await;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    assert_eq!(
        conn.hops()[0].banner.as_ref().map(|b| b.as_str()),
        Some("Authorized use only\n")
    );

    let mut shell = conn
        .open_shell(Pty::new("xterm-256color", 120, 40))
        .await
        .unwrap();
    shell.write(b"hello\n").await.unwrap();
    let mut got = Vec::new();
    while got.len() < 6 {
        match tokio::time::timeout(Duration::from_secs(5), shell.recv())
            .await
            .unwrap()
        {
            Some(ChannelEvent::Data(d)) => got.extend_from_slice(&d),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got, b"hello\n");
    shell.resize(100, 30).await.unwrap();
    // Resize is fire-and-forget; give the server a moment.
    for _ in 0..50 {
        if server.count("resize:100x30") == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(server.count("pty:xterm-256color:120x40"), 1);
    assert_eq!(server.count("resize:100x30"), 1);

    let out = conn
        .exec_output(&["printf", "%s", "a b; $(id)"], 1 << 16)
        .await
        .unwrap();
    assert_eq!(out.stdout, b"ran: printf %s 'a b; $(id)'\n".to_vec());
    assert_eq!(out.stderr, b"err\n");
    assert_eq!(out.exit_status, Some(7));
    assert!(!out.truncated);
    let small = conn.exec_output(&["x"], 4).await.unwrap();
    assert!(small.truncated);

    let t = std::time::Instant::now();
    let err = match conn.open_sftp().await {
        Ok(_) => panic!("SFTP unexpectedly opened"),
        Err(e) => e,
    };
    assert!(matches!(err, Error::SftpUnavailable(_)), "{err}");
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "no hang on a missing subsystem"
    );
    // The shell still works after the SFTP failure (REG-017).
    shell.write(b"x").await.unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(5), shell.recv())
            .await
            .unwrap(),
        Some(ChannelEvent::Data(_))
    ));
}

async fn echo_server() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let task = tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    (addr, task)
}

#[tokio::test]
async fn local_forward_is_loopback_and_stops_on_drop() {
    let (_server, c, _d) = key_server(8).await;
    let (echo, echo_task) = echo_server().await;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();

    // BUG-350: a program that listens on every address keeps its port.
    #[cfg(unix)]
    {
        let other = std::net::TcpListener::bind("0.0.0.0:0").expect("listen");
        let mut taken = LocalForward::new("127.0.0.1", echo.port());
        taken
            .bind
            .set_port(other.local_addr().expect("address").port());
        let e = conn.forward_local(taken).await.err();
        assert!(
            matches!(e, Some(myxterm_ssh::Error::ForwardBind { .. })),
            "{e:?}"
        );
    }
    let mut bad = LocalForward::new("127.0.0.1", echo.port());
    bad.bind = "0.0.0.0:0".parse().unwrap();
    assert!(matches!(
        conn.forward_local(bad).await,
        Err(Error::Forward(_))
    ));

    let fwd = conn
        .forward_local(LocalForward::new("127.0.0.1", echo.port()))
        .await
        .unwrap();
    let addr = fwd.local_addr();
    assert!(addr.ip().is_loopback());
    for msg in [&b"ping"[..], b"second connection"] {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(msg).await.unwrap();
        let mut buf = vec![0u8; msg.len()];
        tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(buf, msg);
    }
    drop(fwd);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        tokio::net::TcpStream::connect(addr).await.is_err(),
        "listener closed when the handle was dropped"
    );
    echo_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_connection_leaves_no_tasks_or_listeners() {
    let (server, c, _d) = key_server(9).await;
    let (echo, echo_task) = echo_server().await;
    let metrics = tokio::runtime::Handle::current().metrics();
    let baseline = metrics.num_alive_tasks();

    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let fwd = conn
        .forward_local(LocalForward::new("127.0.0.1", echo.port()))
        .await
        .unwrap();
    let addr = fwd.local_addr();
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    s.write_all(b"x").await.unwrap();
    let mut b = [0u8; 1];
    s.read_exact(&mut b).await.unwrap();
    assert!(metrics.num_alive_tasks() > baseline);

    // Drop the connection while the shell, the forward and a forwarded TCP connection are all alive.
    drop(conn);
    let mut alive = usize::MAX;
    for _ in 0..250 {
        alive = metrics.num_alive_tasks();
        if alive <= baseline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        alive <= baseline,
        "leaked tasks: {alive} alive, baseline {baseline}"
    );
    // The shell sees its channel end; the forwarded socket is closed; the listener is gone.
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if shell.recv().await.is_none() {
                    break;
                }
            }
        })
        .await,
        Ok(())
    );
    let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut b))
        .await
        .unwrap();
    assert!(matches!(n, Ok(0) | Err(_)));
    drop(fwd);
    assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    drop(server);
    echo_task.abort();
}

#[tokio::test]
async fn explicit_disconnect_closes_transport() {
    let (_server, c, _d) = key_server(11).await;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    conn.disconnect().await;
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), async {
            while shell.recv().await.is_some() {}
        })
        .await,
        Ok(())
    );
}

#[tokio::test]
async fn tcp_connect_failure_is_a_network_error() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    let (_d, kh) = tmp();
    let mut c = ConnectConfig::new(HopConfig::new("127.0.0.1", port, USER), vec![kh]);
    c.agent = AgentSource::Disabled;
    let err = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
    assert_eq!(err.category(), "network", "{err}");
}

#[tokio::test]
async fn config_without_known_hosts_is_rejected() {
    let c = ConnectConfig::new(HopConfig::new("127.0.0.1", 22, USER), vec![]);
    assert!(matches!(
        connect(c, ScriptBroker::new(vec![])).await,
        Err(Error::Config(_))
    ));
}

/// Public interop 2026-11-28: with an AEAD cipher the reported MAC is `<implicit>` (the engine used to name the unused
/// negotiated HMAC); with a cipher that needs a MAC, the MAC in use is named.
#[tokio::test]
async fn negotiated_names_report_the_mac_actually_in_use() {
    let server = password_server("pw");
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let conn = connect(cfg(&server, &kh), ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    let n = conn.hops()[0].negotiated.clone().expect("negotiated names");
    assert_eq!(n.cipher, "chacha20-poly1305@openssh.com");
    assert_eq!(n.mac, myxterm_ssh::IMPLICIT_MAC);
    assert_eq!(n.host_key, "ssh-ed25519");
    drop(conn);

    let ctr_only = TestServer::start(
        2,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            ciphers: Some(vec![russh::cipher::AES_256_CTR]),
            ..Default::default()
        },
    );
    trust(&kh, &ctr_only);
    let conn = connect(cfg(&ctr_only, &kh), ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    let n = conn.hops()[0].negotiated.clone().expect("negotiated names");
    assert_eq!(n.cipher, "aes256-ctr");
    assert!(n.mac.starts_with("hmac-sha2-"), "{n:?}");
}

/// SSH-111: deploying a public key over a real connection appends it once to `~/.ssh/authorized_keys` (HOME is a
/// temporary folder; the server runs exec requests with the local /bin/sh) and reports the target hop's account.
#[cfg(unix)]
#[tokio::test]
async fn deploy_public_key_appends_once() {
    use myxterm_ssh::deploy::{DEPLOY_SCRIPT, DeployOutcome, deploy_public_key, deploy_target};
    use myxterm_ssh::keys::{KeyGenRequest, KeyType, generate_key};
    let home = tempfile::tempdir().unwrap();
    let server = TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            exec_shell: true,
            exec_home: Some(home.path().to_path_buf()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let broker = ScriptBroker::new(vec![password("pw")]);
    let conn = connect(cfg(&server, &kh), broker).await.unwrap();
    assert_eq!(
        deploy_target(&conn).unwrap(),
        format!("{USER}@127.0.0.1:{}", server.port())
    );

    let keys = tempfile::tempdir().unwrap();
    let info = generate_key(&KeyGenRequest {
        key_type: KeyType::Ed25519,
        dir: keys.path().to_path_buf(),
        name: "id_ed25519".into(),
        comment: "me@laptop".into(),
        passphrase: None,
    })
    .unwrap()
    .info;
    let t = Duration::from_secs(10);
    assert_eq!(
        deploy_public_key(&conn, &info, t).await,
        Ok(DeployOutcome::Added)
    );
    assert_eq!(
        deploy_public_key(&conn, &info, t).await,
        Ok(DeployOutcome::AlreadyPresent)
    );
    let text = std::fs::read_to_string(home.path().join(".ssh/authorized_keys")).unwrap();
    assert_eq!(text, format!("{} me@laptop\n", info.openssh_public()));
    // The command string is the constant script; the key travelled on stdin only.
    assert_eq!(server.count(&format!("exec:sh -c '{DEPLOY_SCRIPT}'")), 2);
    let blob = info.openssh_public().split(' ').nth(1).unwrap().to_string();
    assert!(server.events().iter().all(|e| !e.contains(&blob)));
}

/// R3 M1: a host that does not run the script (here the canned exec reply, exit 7) is never reported as added.
#[cfg(unix)]
#[tokio::test]
async fn deploy_on_a_host_without_the_script_is_an_error() {
    use myxterm_ssh::deploy::deploy_public_key;
    use myxterm_ssh::keys::{KeyGenRequest, KeyType, generate_key};
    let server = password_server("pw");
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let conn = connect(cfg(&server, &kh), ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    let keys = tempfile::tempdir().unwrap();
    let info = generate_key(&KeyGenRequest {
        key_type: KeyType::Ed25519,
        dir: keys.path().to_path_buf(),
        name: "k".into(),
        comment: String::new(),
        passphrase: None,
    })
    .unwrap()
    .info;
    let err = deploy_public_key(&conn, &info, Duration::from_secs(10))
        .await
        .unwrap_err();
    assert!(err.contains("exit 7"), "{err}");
}

/// Issue #292: a saved session's remote command runs on a PTY instead of the login shell, as `ssh -t host cmd` does:
/// the PTY request comes first, then `exec` with the command verbatim, and no shell request.
#[tokio::test]
async fn a_remote_command_runs_on_a_pty_instead_of_the_shell() {
    let (server, c, _d) = key_server(31).await;
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let mut shell = conn
        .open_command(Pty::new("xterm-256color", 100, 30), "sudo -i")
        .await
        .unwrap();
    let mut got = Vec::new();
    while !got.ends_with(b"ran: sudo -i\n") {
        match tokio::time::timeout(Duration::from_secs(5), shell.recv())
            .await
            .unwrap()
        {
            Some(ChannelEvent::Data(d)) => got.extend_from_slice(&d),
            Some(_) => {}
            None => break,
        }
    }
    assert!(got.ends_with(b"ran: sudo -i\n"), "{got:?}");
    assert_eq!(server.count("pty:xterm-256color:100x30"), 1);
    assert_eq!(server.count("exec:sudo -i"), 1);
    assert_eq!(server.count("shell"), 0, "no login shell");
    let log = server.events();
    let pty = log.iter().position(|l| l.starts_with("pty:")).unwrap();
    let exec = log.iter().position(|l| l.starts_with("exec:")).unwrap();
    assert!(pty < exec, "the PTY before the command: {log:?}");
    let long = "x".repeat(myxterm_ssh::MAX_COMMAND + 1);
    for bad in ["", "  ", "a\0b", "a\nb", "a\rb", "a\x1bb", long.as_str()] {
        assert!(
            conn.open_command(Pty::new("xterm", 80, 24), bad)
                .await
                .is_err(),
            "{bad:?}"
        );
    }
    assert_eq!(
        server.count("exec:"),
        1,
        "nothing refused reached the server"
    );

    // A server that refuses the command: an error, and no login shell instead.
    let refused = conn
        .open_command(Pty::new("xterm", 80, 24), "refuse")
        .await
        .err()
        .expect("refused");
    assert!(
        matches!(refused, myxterm_ssh::Error::RequestRefused(_)),
        "{refused:?}"
    );
    assert_eq!(server.count("shell"), 0, "no shell fallback");
}

/// Issue #327 (Fable M4): an unattended attempt (automatic reconnect) uses only what needs no person. A server that
/// offers password and keyboard-interactive never sees either started (a keyboard-interactive start can push an MFA
/// request to a phone); an encrypted key is skipped without asking; the broker is never asked anything; a usable key
/// still signs in.
#[tokio::test]
async fn unattended_never_starts_a_method_that_needs_a_person() {
    let client_key = ed25519(11);
    let server = TestServer::start(
        5,
        ServerOpts {
            methods: vec![
                MethodKind::PublicKey,
                MethodKind::KeyboardInteractive,
                MethodKind::Password,
            ],
            password: Some("pw".into()),
            kbd_rounds: vec![("Verification code: ".into(), "123456".into())],
            accepted_key: Some(client_key.public_key().clone()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let r = || {
        (
            PromptKindTag::KeyboardInteractive,
            Answer::Responses(vec![Secret::new("123456")]),
        )
    };

    // No usable key: the attempt fails at sign-in, and nothing that needs a person was started.
    let mut c = cfg(&server, &kh);
    c.unattended = true;
    let enc = d.path().join("id_enc");
    let encrypted = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "pass phrase", "-C", "", "-f"])
        .arg(&enc)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if encrypted {
        c.target = c.target.with_identity_file(&enc);
    }
    let broker = ScriptBroker::new(vec![password("pw"), r()]);
    let err = connect(c, broker.clone()).await.unwrap_err();
    // A key that was skipped because it needs a passphrase is "needs you" (Cancelled), not a refusal by the server
    // (issue #327, Fable code review): an automatic reconnect then stops and waits for R without counting a failure.
    if encrypted {
        assert!(matches!(err, Error::Cancelled { .. }), "{err}");
    } else {
        assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    }
    assert!(broker.seen().is_empty(), "{:?}", broker.kinds());
    assert_eq!(server.count("auth:password"), 0, "{:?}", server.events());
    assert_eq!(server.count("kbd:start"), 0, "{:?}", server.events());

    // A usable key file still signs in unattended.
    let key_path = write_key(d.path(), "id_ok", &client_key);
    let mut c = cfg(&server, &kh);
    c.unattended = true;
    c.target = c.target.with_identity_file(&key_path);
    let broker = ScriptBroker::new(vec![password("pw"), r()]);
    connect(c, broker.clone()).await.unwrap();
    assert!(broker.seen().is_empty());
    assert_eq!(server.count("auth:publickey:tester:ok"), 1);
}
