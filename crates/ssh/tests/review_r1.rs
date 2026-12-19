//! Regression tests for the findings of the SSH engine design review R1 (SSH_ENGINE_R1), against the
//! in-process russh server. Each test names the finding it guards.

mod support;

use myxterm_ssh::{
    AgentSource, Answer, AuthOutcome, ChannelEvent, ConnectConfig, Error, HopConfig, HostKeyStatus,
    KnownHosts, LegacyAlgorithms, LocalForward, Notice, PromptKind, PromptKindTag, Pty, Secret,
    connect,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use support::*;

fn cfg(server: &TestServer, known_hosts: &Path, user: &str) -> ConnectConfig {
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", server.port(), user),
        vec![known_hosts.to_path_buf()],
    );
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    c
}

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    (d, kh)
}

fn trust(kh: &Path, s: &TestServer) {
    KnownHosts::add(kh, "127.0.0.1", s.port(), &s.host_key, false).unwrap();
}

async fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(
            t.elapsed() < Duration::from_secs(5),
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn key_conn(
    seed: u8,
    cap: Option<usize>,
) -> (TestServer, myxterm_ssh::Connection, tempfile::TempDir) {
    let key = ed25519(seed + 100);
    let server = TestServer::start(
        seed,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(key.public_key().clone()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let path = write_key(d.path(), "id", &key);
    let mut c = cfg(&server, &kh, "tester");
    c.target = c.target.with_identity_file(path);
    if let Some(cap) = cap {
        c.channel_byte_cap = cap;
    }
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    (server, conn, d)
}

async fn echo_round_trip(shell: &mut myxterm_ssh::Shell, msg: &[u8]) -> Duration {
    let t = Instant::now();
    shell.write(msg).await.unwrap();
    let mut got = Vec::new();
    while got.len() < msg.len() {
        match tokio::time::timeout(Duration::from_secs(5), shell.recv())
            .await
            .expect("shell echo stalled")
        {
            Some(ChannelEvent::Data(d)) => got.extend_from_slice(&d),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(got, msg);
    t.elapsed()
}

/// B1 + F-COR-1: a consumer that stops reading pauses only its own channel (the SSH window closes, nothing is cut);
/// the shell keeps echoing, the paused channel holds at most one window, and all of it arrives once read again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b1_stalled_consumer_does_not_stall_the_transport() {
    let (_server, conn, _d) = key_conn(30, None).await;
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    echo_round_trip(&mut shell, b"warm-up\n").await;

    // 128 MiB flood on another channel of the same transport, and nobody reads it for now.
    let mut flood = conn.exec(&["flood"]).await.unwrap();
    let mut worst = Duration::ZERO;
    for i in 0..20 {
        let msg = format!("ping {i}\n");
        worst = worst.max(echo_round_trip(&mut shell, msg.as_bytes()).await);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        worst < Duration::from_millis(500),
        "shell echo p100 {worst:?} while another channel stalls"
    );
    assert_eq!(flood.reader.close_reason(), None, "the flood was cut");
    let buffered = flood.reader.buffered();
    assert!(
        buffered <= myxterm_ssh::CHANNEL_WINDOW as usize + 64 * 1024,
        "{buffered} bytes buffered for a paused reader"
    );

    // Read again: everything arrives (the server's flood task leaves the channel open afterwards).
    let mut received = 0usize;
    while received < 128 * 1024 * 1024 {
        match tokio::time::timeout(Duration::from_secs(10), flood.recv())
            .await
            .expect("flood stalled after resuming")
        {
            Some(ChannelEvent::Data(d)) => received += d.len(),
            Some(_) => {}
            None => panic!("closed: {:?}", flood.reader.close_reason()),
        }
    }
    assert_eq!(received, 128 * 1024 * 1024);
    assert_eq!(flood.reader.close_reason(), None);

    // The transport is still fine, and disconnect returns promptly.
    echo_round_trip(&mut shell, b"after\n").await;
    let t = Instant::now();
    conn.disconnect().await;
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "disconnect took {:?}",
        t.elapsed()
    );
}

/// B2: a pinned host whose recorded key can't be read is a hard stop, not a first use.
#[tokio::test]
async fn b2_unreadable_entry_pins_the_host() {
    let server = TestServer::start(
        31,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    std::fs::write(
        &kh,
        format!(
            "\u{feff}[127.0.0.1]:{} ssh-future-alg AAAAD3NzaC1mdXR1cmUtYWxn\n",
            server.port()
        ),
    )
    .unwrap();
    let broker = ScriptBroker::new(vec![accept_host(), password("pw")]);
    let err = connect(cfg(&server, &kh, "u"), broker.clone())
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::HostKeyUnverifiable { line: 1, .. }),
        "{err}"
    );
    assert_eq!(err.category(), "host-key");
    assert!(
        broker.seen().is_empty(),
        "no first-use card for a pinned host"
    );
    assert_eq!(server.count("auth:"), 0);
    // And add() can't paper over it.
    assert!(KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).is_err());
}

/// B3: after a Changed refusal, KnownHosts::add refuses to record the new key.
#[tokio::test]
async fn b3_add_cannot_turn_changed_into_known() {
    let server = TestServer::start(
        32,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    KnownHosts::add(
        &kh,
        "127.0.0.1",
        server.port(),
        &host_key_of(&ed25519(1)),
        false,
    )
    .unwrap();
    let err = connect(cfg(&server, &kh, "u"), ScriptBroker::new(vec![]))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::HostKeyChanged { .. }), "{err}");
    assert!(KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).is_err());
    let err = connect(cfg(&server, &kh, "u"), ScriptBroker::new(vec![]))
        .await
        .unwrap_err();
    assert!(
        matches!(err, Error::HostKeyChanged { .. }),
        "still refused: {err}"
    );
}

/// B4: dropping a Connection on a thread with no tokio runtime still disconnects, even with a reader task parked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b4_drop_without_runtime_disconnects() {
    let (server, conn, _d) = key_conn(33, None).await;
    let shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    let (mut reader, writer) = shell.split();
    let parked = tokio::spawn(async move { while reader.recv().await.is_some() {} });
    std::thread::spawn(move || {
        assert!(
            tokio::runtime::Handle::try_current().is_err(),
            "this thread has no runtime"
        );
        drop(conn);
    })
    .join()
    .unwrap();
    eventually("the server to see the session end", || {
        server.count("session:end") == 1
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), parked)
        .await
        .unwrap()
        .unwrap();
    // A writer dropped off-runtime is fine too.
    std::thread::spawn(move || drop(writer)).join().unwrap();
}

/// B4: dropping the connect() future while a host-key card is open cancels the prompt and closes the socket.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn b4_dropped_connect_during_host_key_prompt_closes_socket() {
    let server = TestServer::start(
        34,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    let broker = ScriptBroker::hanging();
    let task = tokio::spawn(connect(cfg(&server, &kh, "u"), broker.clone()));
    eventually("the host-key prompt", || broker.seen().len() == 1).await;
    task.abort();
    eventually("the server to see the session end", || {
        server.count("session:end") == 1
    })
    .await;
    assert_eq!(server.count("auth:"), 0);
}

/// M1: empty keyboard-interactive rounds can't reset the attempt ledger.
#[tokio::test]
async fn m1_empty_first_round_does_not_bypass_attempt_cap() {
    let server = TestServer::start(
        35,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![("Code: ".into(), "never-typed".into())],
            kbd_empty_first: true,
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let r = || {
        (
            PromptKindTag::KeyboardInteractive,
            Answer::Responses(vec![Secret::new("wrong")]),
        )
    };
    let broker = ScriptBroker::with_retry(vec![r(), r(), r(), r(), r()]);
    let err = connect(cfg(&server, &kh, "u"), broker.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    let attempts: Vec<u32> = broker.seen().iter().map(|p| p.attempt).collect();
    assert_eq!(attempts, vec![1, 2, 3], "the 4th attempt is never asked");
}

/// M2: outcomes are reported, the banner arrives as a notice even on failure, prompts carry the verified host key, and a
/// passphrase card can skip the key.
#[tokio::test]
async fn m2_outcomes_notices_host_key_and_skip() {
    let server = TestServer::start(
        36,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("right".into()),
            banner: Some("Authorized use only\u{202E}!\n".into()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &server);
    let broker = ScriptBroker::with_retry(vec![password("wrong"), password("right")]);
    let conn = connect(cfg(&server, &kh, "u"), broker.clone())
        .await
        .unwrap();
    assert_eq!(
        broker.outcomes(),
        vec![
            (0, PromptKindTag::Password, AuthOutcome::Rejected),
            (0, PromptKindTag::Password, AuthOutcome::Accepted)
        ]
    );
    let p = &broker.seen()[0];
    assert_eq!(p.host_key, server.host_key);
    assert_eq!(p.host_key_status, Some(HostKeyStatus::Known));
    assert!(p.may_release_stored_secret());
    assert_eq!(conn.hops()[0].authenticated_with, "password");
    assert!(conn.hops()[0].negotiated.is_some());

    // Banner delivered as a notice, sanitised, even when authentication then fails.
    let broker = ScriptBroker::new(vec![]);
    let _ = connect(cfg(&server, &kh, "u"), broker.clone())
        .await
        .unwrap_err();
    assert!(
        broker
            .notices()
            .iter()
            .any(|(_, n)| matches!(n, Notice::Banner(b) if b.as_str() == "Authorized use only!\n")),
        "{:?}",
        broker.notices()
    );

    // SkipKey: an encrypted key is skipped and the password still asked (needs ssh-keygen).
    let (d, kh2) = tmp();
    trust(&kh2, &server);
    let key_path = d.path().join("id_enc");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "secret phrase", "-C", "", "-f"])
        .arg(&key_path)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !made {
        eprintln!("SKIP (SkipKey part): ssh-keygen not available");
        return;
    }
    let both = TestServer::start(
        37,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("right".into()),
            ..Default::default()
        },
    );
    trust(&kh2, &both);
    let mut c = cfg(&both, &kh2, "u");
    c.target = c.target.with_identity_file(&key_path);
    let broker = ScriptBroker::new(vec![
        (PromptKindTag::KeyPassphrase, Answer::SkipKey),
        password("right"),
    ]);
    let conn = connect(c, broker.clone()).await.unwrap();
    assert_eq!(
        broker.kinds(),
        vec![
            (0, PromptKindTag::KeyPassphrase),
            (0, PromptKindTag::Password)
        ]
    );
    assert_eq!(conn.hops()[0].authenticated_with, "password");
    assert_eq!(
        both.count("auth:offer"),
        0,
        "the skipped key was never offered"
    );
}

/// M3: a hung agent is skipped after its own short timeout; the hop does not fail.
#[cfg(unix)]
#[tokio::test]
async fn m3_hung_agent_is_skipped() {
    let server = TestServer::start(
        38,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let sock = d.path().join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let hold = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = listener.accept().await {
            held.push(s); // accept, never answer
        }
    });
    let mut c = cfg(&server, &kh, "u");
    c.agent = AgentSource::Path(sock);
    c.agent_timeout = Duration::from_millis(300);
    c.timeout = Duration::from_secs(2);
    let broker = ScriptBroker::new(vec![password("pw")]);
    let t = Instant::now();
    let conn = connect(c, broker.clone()).await.unwrap();
    assert!(t.elapsed() < Duration::from_secs(2), "{:?}", t.elapsed());
    assert_eq!(conn.hops()[0].authenticated_with, "password");
    hold.abort();
}

/// M4: too many questions in one round fail it; server text is sanitised.
#[tokio::test]
async fn m4_kbd_prompt_cap_and_sanitising() {
    let flood = TestServer::start(
        39,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![("Q: ".into(), "a".into())],
            kbd_prompts_per_round: myxterm_ssh::MAX_KBD_PROMPTS + 1,
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &flood);
    let broker = ScriptBroker::new(vec![]);
    let err = connect(cfg(&flood, &kh, "u"), broker.clone())
        .await
        .unwrap_err();
    assert!(matches!(err, Error::AuthFailed { .. }), "{err}");
    assert!(
        broker.seen().is_empty(),
        "the oversized round never reaches a card"
    );

    let fake = TestServer::start(
        40,
        ServerOpts {
            methods: vec![MethodKind::KeyboardInteractive],
            kbd_rounds: vec![(
                "Pass\u{202E}word:\u{200B}\nMyXterm: saved password used".into(),
                "x".into(),
            )],
            ..Default::default()
        },
    );
    trust(&kh, &fake);
    let broker = ScriptBroker::new(vec![(
        PromptKindTag::KeyboardInteractive,
        Answer::Responses(vec![Secret::new("x")]),
    )]);
    connect(cfg(&fake, &kh, "u"), broker.clone()).await.unwrap();
    match &broker.seen()[0].kind {
        PromptKind::KeyboardInteractive { prompts, .. } => {
            // Bidi and zero-width characters are gone. The line break is kept (BUG-160, #359: a menu is one
            // prompt): the card draws every line of a prompt inside its framed "from the server" block, so a second
            // line can't pass for MyXterm's own words.
            assert_eq!(
                prompts[0].text.as_str(),
                "Password:\nMyXterm: saved password used"
            );
        }
        other => panic!("{other:?}"),
    }
}

/// M6: one budget for all public-key offers, so the password card is still reached.
#[tokio::test]
async fn m6_key_offer_budget_leaves_room_for_password() {
    let server = TestServer::start(
        41,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("pw".into()),
            accepted_key: Some(ed25519(200).public_key().clone()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let mut c = cfg(&server, &kh, "u");
    for i in 0..8u8 {
        let p = write_key(d.path(), &format!("id_{i}"), &ed25519(150 + i));
        c.target = c.target.with_identity_file(p);
    }
    c.max_key_offers = 3;
    let broker = ScriptBroker::new(vec![password("pw")]);
    let conn = connect(c, broker.clone()).await.unwrap();
    assert_eq!(server.count("auth:offer"), 3, "{:?}", server.events());
    assert_eq!(conn.hops()[0].authenticated_with, "password");
}

/// M8: the connection reports its own end without polling, and forwards stop with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn m8_closed_signal_and_forward_stops() {
    let (server, conn, _d) = key_conn(42, None).await;
    let fwd = conn
        .forward_local(LocalForward::new("127.0.0.1", 9))
        .await
        .unwrap();
    let closed = conn.closed();
    assert!(!conn.is_closed());
    drop(server); // kills the server and its sessions
    let reason = tokio::time::timeout(Duration::from_secs(5), closed)
        .await
        .unwrap();
    assert!(!reason.is_empty());
    assert!(conn.is_closed());
    eventually("the forward to stop", || fwd.is_finished()).await;
}

/// M9: a server that accepts only SHA-1 RSA signatures gets none unless the hop opts in, and the opt-in is reported.
#[tokio::test]
async fn m9_sha1_rsa_user_signature_needs_opt_in() {
    let (d, kh) = tmp();
    let key_path = d.path().join("id_rsa");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "rsa", "-b", "2048", "-N", "", "-C", "", "-f"])
        .arg(&key_path)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !made {
        eprintln!("SKIP: ssh-keygen not available");
        return;
    }
    let pubkey = russh::keys::load_public_key(key_path.with_extension("pub")).unwrap();
    let server = TestServer::start(
        43,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            accepted_key: Some(pubkey),
            sha1_rsa_only: true,
            ..Default::default()
        },
    );
    trust(&kh, &server);
    let mut c = cfg(&server, &kh, "u");
    c.target = c.target.with_identity_file(&key_path);
    let err = connect(c.clone(), ScriptBroker::new(vec![]))
        .await
        .unwrap_err();
    match &err {
        Error::AuthFailed { tried, .. } => assert!(tried.contains("SHA-1"), "{tried}"),
        e => panic!("{e}"),
    }
    assert_eq!(server.count("auth:offer"), 0, "nothing signed with SHA-1");

    c.target.legacy = LegacyAlgorithms {
        rsa_sha1_user_sig: true,
        ..LegacyAlgorithms::default()
    };
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    assert_eq!(
        conn.hops()[0].legacy_used.len(),
        1,
        "{:?}",
        conn.hops()[0].legacy_used
    );
}

/// F23: with passwords on both hops, each server sees only its own password; a changed jump key sends nothing anywhere;
/// secrets never appear in error text.
#[tokio::test]
async fn f23_jump_secrets_stay_on_their_hop() {
    let target = TestServer::start(
        44,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("target-pw".into()),
            ..Default::default()
        },
    );
    let jump = TestServer::start(
        45,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("jump-pw".into()),
            ..Default::default()
        },
    );
    let (_d, kh) = tmp();
    trust(&kh, &jump);
    trust(&kh, &target);
    let mut c = ConnectConfig::new(
        HopConfig::new("127.0.0.1", target.port(), "inner"),
        vec![kh.clone()],
    )
    .with_jump(HopConfig::new("127.0.0.1", jump.port(), "outer"));
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    let broker = ScriptBroker::new(vec![password("jump-pw"), password("target-pw")]);
    let conn = connect(c.clone(), broker.clone()).await.unwrap();
    conn.disconnect().await;
    eventually("both sessions to end", || {
        target.count("session:end") == 1 && jump.count("session:end") == 1
    })
    .await;
    assert_eq!(
        broker.kinds(),
        vec![(0, PromptKindTag::Password), (1, PromptKindTag::Password)]
    );
    assert!(!broker.seen()[0].may_release_stored_secret(), "jump hop");
    assert!(broker.seen()[1].may_release_stored_secret(), "target hop");
    assert_eq!(
        jump.events()
            .iter()
            .filter(|e| e.starts_with("auth:password"))
            .collect::<Vec<_>>(),
        ["auth:password:outer:ok"]
    );
    assert_eq!(
        target
            .events()
            .iter()
            .filter(|e| e.starts_with("auth:password"))
            .collect::<Vec<_>>(),
        ["auth:password:inner:ok"]
    );

    // A changed key on the jump hop: no credential to anyone, no channel to the target.
    let (_d2, kh2) = tmp();
    KnownHosts::add(
        &kh2,
        "127.0.0.1",
        jump.port(),
        &host_key_of(&ed25519(9)),
        false,
    )
    .unwrap();
    c.known_hosts = vec![kh2];
    let before_jump = jump.count("auth:");
    let before_target = target.events().len();
    let broker = ScriptBroker::new(vec![
        password("CANARY-jump-1f3a"),
        password("CANARY-target-9c2e"),
    ]);
    let err = connect(c.clone(), broker.clone()).await.unwrap_err();
    assert!(
        matches!(&err, Error::HostKeyChanged { hop, .. } if hop.index == 0),
        "{err}"
    );
    assert!(broker.seen().is_empty());
    assert_eq!(jump.count("auth:"), before_jump);
    assert_eq!(
        jump.count("direct-tcpip"),
        1,
        "only the first, successful connect opened a channel"
    );
    assert_eq!(target.events().len(), before_target);

    // Wrong passwords: the error text never contains them.
    c.known_hosts = vec![kh];
    let broker = ScriptBroker::new(vec![password("CANARY-jump-1f3a")]);
    let err = connect(c, broker).await.unwrap_err();
    for text in [format!("{err}"), format!("{err:?}")] {
        assert!(!text.contains("CANARY"), "{text}");
    }
}

/// F13: a connect config with keepalive.max_missed = 0 ("never give up") is rejected.
#[tokio::test]
async fn f13_keepalive_zero_rejected() {
    let (_d, kh) = tmp();
    let mut c = ConnectConfig::new(HopConfig::new("127.0.0.1", 22, "u"), vec![kh]);
    c.keepalive = Some(myxterm_ssh::Keepalive {
        interval: Duration::from_secs(1),
        max_missed: 0,
    });
    assert!(matches!(
        connect(c, ScriptBroker::new(vec![])).await,
        Err(Error::Config(_))
    ));
}

/// F-PERF-4 (FULL_REVIEW_2026-12-02): decrypting passphrase-protected keys (bcrypt-pbkdf) for several connections at
/// once must not stall another connection's shell on the same two-worker runtime.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f_perf_4_key_passphrase_kdf_does_not_stall_other_connections() {
    use russh::keys::ssh_key::{Cipher, Kdf, LineEnding};
    const ROUNDS: u32 = 400; // several hundred milliseconds per decrypt, like `ssh-keygen -a 400`
    const PASS: &str = "correct horse";
    let (server, conn, d) = key_conn(60, None).await;
    let mut shell = conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    echo_round_trip(&mut shell, b"warm-up\n").await;

    // The key `key_conn` trusts, encrypted with an expensive KDF.
    let key = ed25519(160)
        .encrypt_with(
            Cipher::Aes256Ctr,
            Kdf::Bcrypt {
                salt: vec![7u8; 16],
                rounds: ROUNDS,
            },
            0x1234_5678,
            PASS.as_bytes(),
        )
        .unwrap();
    let path = d.path().join("id_enc");
    std::fs::write(&path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
    let kh = d.path().join("known_hosts");

    let t = Instant::now();
    let mut signing_in = Vec::new();
    for _ in 0..4 {
        let mut c = cfg(&server, &kh, "tester");
        c.target = c.target.with_identity_file(path.clone());
        // The KDF counts against the authentication timeout; slow CI runners need more than the fixture's 5 s.
        c.timeout = Duration::from_secs(60);
        let broker = ScriptBroker::new(vec![(
            PromptKindTag::KeyPassphrase,
            Answer::Secret(Secret::new(PASS)),
        )]);
        signing_in.push(tokio::spawn(connect(c, broker)));
    }
    let mut worst = Duration::ZERO;
    let mut rounds = 0;
    // Each round: a 10 ms pause, then an echo. Its wall time minus the pause is how long this connection waited for a
    // runtime worker plus the round trip.
    while signing_in.iter().any(|h| !h.is_finished()) {
        let round = Instant::now();
        tokio::time::sleep(Duration::from_millis(10)).await;
        echo_round_trip(&mut shell, format!("p{rounds}\n").as_bytes()).await;
        worst = worst.max(round.elapsed().saturating_sub(Duration::from_millis(10)));
        rounds += 1;
    }
    let kdf_time = t.elapsed();
    eprintln!(
        "F-PERF-4: 4 sign-ins with a {ROUNDS}-round key took {kdf_time:?}; shell echo p100 {worst:?} over {rounds} round trips"
    );
    for h in signing_in {
        h.await
            .unwrap()
            .expect("signed in with the decrypted key")
            .disconnect()
            .await;
    }
    assert!(
        worst < Duration::from_millis(500),
        "shell echo p100 {worst:?} while 4 keys were decrypted ({kdf_time:?})"
    );
}

/// REG-030: a disabled agent is never opened, even when the hop allows agent sign-in; and a hop that doesn't allow the
/// agent never opens a configured one.
#[cfg(unix)]
#[tokio::test]
async fn a_disabled_or_unallowed_agent_is_never_opened() {
    let server = TestServer::start(
        63,
        ServerOpts {
            methods: vec![MethodKind::PublicKey, MethodKind::Password],
            password: Some("pw".into()),
            ..Default::default()
        },
    );
    let (d, kh) = tmp();
    trust(&kh, &server);
    let sock = d.path().join("agent.sock");
    let listener = tokio::net::UnixListener::bind(&sock).unwrap();
    let opened = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = opened.clone();
    let watch = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((s, _)) = listener.accept().await {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            held.push(s);
        }
    });
    // Disabled with the method allowed, and SSH_AUTH_SOCK pointing at the agent: it must not fall back to it. No other
    // test in this binary reads SSH_AUTH_SOCK (they all name their agent source).
    // SAFETY: set before this test's connects; nothing in this test binary reads the variable concurrently.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("SSH_AUTH_SOCK", &sock);
    }
    let mut c = cfg(&server, &kh, "u");
    c.agent = AgentSource::Disabled;
    c.target = c.target.with_methods(myxterm_ssh::AuthMethods {
        agent: true,
        key_files: false,
        password: true,
        ..Default::default()
    });
    let conn = connect(c, ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    assert_eq!(conn.hops()[0].authenticated_with, "password");
    drop(conn);
    // A configured agent with the method not allowed for this hop.
    let mut c = cfg(&server, &kh, "u");
    c.agent = AgentSource::Path(sock);
    c.target = c.target.with_methods(myxterm_ssh::AuthMethods {
        agent: false,
        key_files: false,
        password: true,
        ..Default::default()
    });
    connect(c, ScriptBroker::new(vec![password("pw")]))
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        opened.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "the agent socket was never opened"
    );
    watch.abort();
}
