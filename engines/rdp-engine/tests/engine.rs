//! The real helper binary, driven through `myxterm_rdp::Client`, against small fake servers on loopback.
//! No RDP server and no password needed: these run everywhere.
//!
//! - P-4: a session that requires NLA refuses a server that selects TLS without it (no TLS handshake, no password
//!   request); Standard RDP Security is refused under every policy.
//! - A session that prefers NLA offers SSL too, and on an SSL selection goes TLS-only: the password is asked for
//!   only after the pinned certificate is verified, and nothing follows the handshake before the answer.
//! - P-2: with the certificate refused (unknown, or pinned and changed), the server receives **zero bytes** after
//!   the TLS handshake attempt: no CredSSP message leaves the client.
//! - A pinned certificate is accepted and the client proceeds to CredSSP.

use myxterm_rdp::proto::{
    Command, ConnectRequest, Event, FailKind, FailPhase, NlaPolicy, SecretText,
};
use myxterm_rdp::{Client, Update};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;
use zeroize::Zeroizing;

const ENGINE: &str = env!("CARGO_BIN_EXE_myxterm-rdp-engine");

fn request(port: u16, policy: NlaPolicy, pin: Option<[u8; 32]>) -> ConnectRequest {
    ConnectRequest {
        relayed: false,
        address_host: "127.0.0.1".into(),
        address_port: port,
        server_name: "rdp.example.test".into(),
        width: 1024,
        height: 768,
        scale: 100,
        policy,
        pin,
        username: "tester".into(),
        domain: String::new(),
        legacy_graphics: false,
        clipboard: myxterm_rdp::proto::ClipboardMode::Text,
        folders: Vec::new(),
        sound: myxterm_rdp::proto::SoundMode::Off,
        keyboard_layout: myxterm_rdp::layout::US,
        gateway: None,
    }
}

fn start(req: ConnectRequest) -> (Client, Receiver<()>) {
    let (tx, rx) = channel();
    let client = Client::spawn(
        Path::new(ENGINE),
        req,
        Box::new(move || {
            let _ = tx.send(());
        }),
    )
    .expect("spawn engine");
    (client, rx)
}

/// Polls until `done` says stop; returns everything seen.
fn collect(client: &Client, rx: &Receiver<()>, done: impl Fn(&Update) -> bool) -> Vec<Update> {
    let mut all = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "timed out; saw {all:?}");
        let _ = rx.recv_timeout(left.min(Duration::from_millis(500)));
        let mut batch = Vec::new();
        client.poll(&mut batch);
        let stop = batch.iter().any(&done);
        all.extend(batch);
        if stop {
            return all;
        }
    }
}

fn is_final(u: &Update) -> bool {
    matches!(
        u,
        Update::Exited(_)
            | Update::Event(Event::Failed { .. })
            | Update::Event(Event::CertUntrusted(_))
            | Update::Event(Event::CertChanged { .. })
            | Update::Event(Event::Connected { .. })
    )
}

/// Reads the client's X.224 Connection Request (one TPKT).
fn read_tpkt(s: &mut impl Read) -> Vec<u8> {
    let mut head = [0u8; 4];
    s.read_exact(&mut head).expect("tpkt header");
    assert_eq!(head[0], 3, "TPKT version");
    let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
    let mut rest = vec![0u8; len - 4];
    s.read_exact(&mut rest).expect("tpkt body");
    rest
}

/// X.224 Connection Confirm with an RDP_NEG_RSP (type 2) or RDP_NEG_FAILURE (type 3).
fn confirm(neg_type: u8, value: u32) -> Vec<u8> {
    let mut v = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
    v.extend_from_slice(&[neg_type, 0x00, 0x08, 0x00]);
    v.extend_from_slice(&value.to_le_bytes());
    v
}

/// The protocols the client asked for in its Connection Request (RDP_NEG_REQ.requestedProtocols).
fn requested_protocols(cr: &[u8]) -> u32 {
    let n = cr.len();
    u32::from_le_bytes([cr[n - 4], cr[n - 3], cr[n - 2], cr[n - 1]])
}

const PROTOCOL_SSL: u32 = 1;
const PROTOCOL_HYBRID: u32 = 2;
const PROTOCOL_HYBRID_EX: u32 = 8;

fn fake_x224(answer: Vec<u8>) -> (u16, std::thread::JoinHandle<u32>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let cr = read_tpkt(&mut s);
        s.write_all(&answer).unwrap();
        let _ = s.flush();
        std::thread::sleep(Duration::from_millis(300));
        requested_protocols(&cr)
    });
    (port, h)
}

/// The helper asked for the password (it does only after a verified certificate).
fn asked_password(updates: &[Update]) -> bool {
    updates
        .iter()
        .any(|u| matches!(u, Update::Event(Event::NeedPassword { .. })))
}

fn nonce_of(updates: &[Update]) -> Option<u64> {
    updates.iter().find_map(|u| match u {
        Update::Event(Event::NeedPassword { nonce, .. }) => Some(*nonce),
        _ => None,
    })
}

fn asked_nla(updates: &[Update]) -> Option<bool> {
    updates.iter().find_map(|u| match u {
        Update::Event(Event::NeedPassword { nla, .. }) => Some(*nla),
        _ => None,
    })
}

fn failure_phase(updates: &[Update]) -> Option<(FailKind, FailPhase)> {
    updates.iter().find_map(|u| match u {
        Update::Event(Event::Failed { kind, phase, .. }) => Some((*kind, *phase)),
        _ => None,
    })
}

fn password(nonce: u64) -> Command {
    Command::Password {
        nonce,
        secret: SecretText(Zeroizing::new("not-a-real-password".into())),
        blank: false,
    }
}

fn failure(updates: &[Update]) -> Option<FailKind> {
    updates.iter().find_map(|u| match u {
        Update::Event(Event::Failed { kind, .. }) => Some(*kind),
        _ => None,
    })
}

#[test]
fn a_session_requiring_nla_offers_only_nla_and_refuses_a_tls_only_server() {
    let (port, server) = fake_x224(confirm(2, PROTOCOL_SSL));
    let (client, rx) = start(request(port, NlaPolicy::Require, None));
    let seen = collect(&client, &rx, is_final);
    let asked = server.join().unwrap();
    assert_eq!(
        asked,
        PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX,
        "a session requiring NLA must not offer TLS ({asked:#x})"
    );
    assert_eq!(
        failure_phase(&seen),
        Some((FailKind::NlaNotOffered, FailPhase::X224)),
        "{seen:?}"
    );
    assert!(!asked_password(&seen), "{seen:?}");
}

#[test]
fn a_session_preferring_nla_offers_tls_too_and_never_standard_security() {
    // The xrdp case: a server without CredSSP. Asked for TLS as well, it can select it (FreeRDP gets SSL).
    let (port, server) = fake_x224(confirm(2, 0));
    let (client, rx) = start(request(port, NlaPolicy::Prefer, None));
    let seen = collect(&client, &rx, is_final);
    let asked = server.join().unwrap();
    assert_eq!(asked, PROTOCOL_SSL | PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX);
    // It selected PROTOCOL_RDP (Standard RDP Security) anyway: refused, named, before TLS.
    assert_eq!(
        failure_phase(&seen),
        Some((FailKind::StandardSecurityOnly, FailPhase::X224)),
        "{seen:?}"
    );
    let message = seen
        .iter()
        .find_map(|u| match u {
            Update::Event(Event::Failed { message, .. }) => Some(message.clone()),
            _ => None,
        })
        .unwrap();
    assert!(message.contains("PROTOCOL_RDP"), "{message}");
}

#[test]
fn standard_rdp_security_is_refused_under_every_policy() {
    for policy in [NlaPolicy::Require, NlaPolicy::Prefer] {
        // Selected outright (what xrdp does for an NLA-only request), and RDP_NEG_FAILURE SSL_NOT_ALLOWED_BY_SERVER.
        for answer in [confirm(2, 0), confirm(3, 2)] {
            let (port, server) = fake_x224(answer);
            let (client, rx) = start(request(port, policy, None));
            let seen = collect(&client, &rx, is_final);
            let asked = server.join().unwrap();
            assert_ne!(asked, 0, "never only standard security");
            assert_eq!(
                failure_phase(&seen),
                Some((FailKind::StandardSecurityOnly, FailPhase::X224)),
                "{policy:?}: {seen:?}"
            );
            assert!(!asked_password(&seen));
        }
    }
}

#[test]
fn a_selection_nobody_asked_for_is_refused() {
    // HYBRID_REQUIRED_BY_SERVER although HYBRID was offered, two protocols at once, RDSTLS.
    for answer in [
        confirm(3, 5),
        confirm(2, PROTOCOL_SSL | PROTOCOL_HYBRID),
        confirm(2, 4),
    ] {
        let (port, server) = fake_x224(answer);
        let (client, rx) = start(request(port, NlaPolicy::Prefer, None));
        let seen = collect(&client, &rx, is_final);
        server.join().unwrap();
        assert_eq!(
            failure_phase(&seen),
            Some((FailKind::UnsupportedSecurity, FailPhase::X224)),
            "{seen:?}"
        );
    }
}

struct Cert {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

fn self_signed() -> Cert {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["rdp.example.test".to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    Cert {
        der: cert.der().clone(),
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    }
}

/// Selects HYBRID, then runs a TLS server with `cert`. Returns how many application bytes it read after the
/// handshake (`None` if the handshake failed) and how many raw bytes arrived after the client's Finished.
fn fake_tls(cert: Cert) -> (u16, std::thread::JoinHandle<Option<usize>>) {
    fake_tls_with(cert, PROTOCOL_HYBRID, &[])
}

/// Like [`fake_tls`], selecting `protocol`, and sending `junk` in clear right after the Connection Confirm (in the
/// same write), before the TLS handshake.
fn fake_tls_with(
    cert: Cert,
    protocol: u32,
    junk: &'static [u8],
) -> (u16, std::thread::JoinHandle<Option<usize>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = read_tpkt(&mut s);
        let mut first = confirm(2, protocol);
        first.extend_from_slice(junk);
        s.write_all(&first).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der.clone()], cert.key.clone_key())
            .unwrap();
        let mut conn = rustls::ServerConnection::new(Arc::new(cfg)).unwrap();
        let mut tls = rustls::Stream::new(&mut conn, &mut s);
        let mut buf = [0u8; 4096];
        // `read` drives the handshake; it fails when the client aborts it with an alert.
        tls.read(&mut buf).ok()
    });
    (port, h)
}

#[test]
fn unknown_certificate_stops_before_credssp_and_shows_its_fingerprint() {
    let cert = self_signed();
    let fp = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start(request(port, NlaPolicy::Require, None));
    let seen = collect(&client, &rx, is_final);
    let app_bytes = server.join().unwrap();
    assert_eq!(app_bytes, None, "the handshake must fail: no CredSSP bytes");
    assert!(
        !asked_password(&seen),
        "no password is asked for (no keychain read) before the certificate decision: {seen:?}"
    );
    match seen.iter().find_map(|u| match u {
        Update::Event(Event::CertUntrusted(info)) => Some(info.clone()),
        _ => None,
    }) {
        Some(info) => {
            assert_eq!(info.sha256, fp);
            assert!(info.sans.iter().any(|s| s == "rdp.example.test"));
        }
        None => panic!("no certificate card: {seen:?}"),
    }
}

#[test]
fn changed_certificate_on_a_pinned_host_is_a_hard_stop() {
    let cert = self_signed();
    let presented = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start(request(port, NlaPolicy::Require, Some([0x11; 32])));
    let seen = collect(&client, &rx, is_final);
    assert_eq!(
        server.join().unwrap(),
        None,
        "no CredSSP bytes after a refused certificate"
    );
    assert!(
        !asked_password(&seen),
        "no password for a changed certificate: {seen:?}"
    );
    assert!(
        seen.iter().any(|u| matches!(u,
            Update::Event(Event::CertChanged { pinned, presented: p })
                if *pinned == [0x11; 32] && p.sha256 == presented)),
        "{seen:?}"
    );
}

#[test]
fn pinned_certificate_is_accepted_and_credssp_starts() {
    let cert = self_signed();
    let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start(request(port, NlaPolicy::Prefer, Some(pin)));
    // The certificate is verified, so the helper asks; the answer goes out only now.
    let mut seen = collect(&client, &rx, |u| {
        is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
    });
    assert_eq!(asked_nla(&seen), Some(true), "{seen:?}");
    let nonce = nonce_of(&seen).unwrap_or_else(|| panic!("{seen:?}"));
    client.send(&password(nonce));
    seen.extend(collect(&client, &rx, is_final));
    let app = server.join().unwrap();
    assert!(
        app.is_some_and(|n| n > 0),
        "the client sends its first CredSSP TSRequest after a pinned handshake ({app:?})"
    );
    // The fake server then hangs up: an authentication or network failure, never a certificate card.
    assert!(
        !seen.iter().any(|u| matches!(
            u,
            Update::Event(Event::CertUntrusted(_)) | Update::Event(Event::CertChanged { .. })
        )),
        "{seen:?}"
    );
}

/// TLS without NLA (the server selected SSL, the session allows it): asked only after the pinned certificate,
/// with `nla: false`; until the answer the server gets nothing after the handshake; then the connection goes on
/// (MCS Connect Initial over TLS) with or without a password.
#[test]
fn tls_without_nla_asks_after_the_certificate_and_waits_for_the_answer() {
    for typed in ["not-a-real-password", ""] {
        let cert = self_signed();
        let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
        let (port, server) = fake_tls_with(cert, PROTOCOL_SSL, &[]);
        let (client, rx) = start(request(port, NlaPolicy::Prefer, Some(pin)));
        let seen = collect(&client, &rx, |u| {
            is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
        });
        assert_eq!(asked_nla(&seen), Some(false), "{seen:?}");
        let nonce = nonce_of(&seen).unwrap();
        // Nothing goes to the server while the app decides (the fake server reads with a 5 s timeout).
        std::thread::sleep(Duration::from_millis(500));
        client.send(&Command::Password {
            nonce,
            secret: SecretText(Zeroizing::new(typed.into())),
            blank: false,
        });
        let _ = collect(&client, &rx, is_final);
        let app = server.join().unwrap();
        assert!(
            app.is_some_and(|n| n > 0),
            "after the answer the connection continues over TLS ({typed:?}: {app:?})"
        );
    }
}

#[test]
fn require_nla_and_a_forged_ssl_selection_make_no_tls_handshake() {
    // An attacker rewrites the cleartext selection to SSL: refused before TLS, no password request.
    let cert = self_signed();
    let (port, server) = fake_tls_with(cert, PROTOCOL_SSL, &[]);
    let (client, rx) = start(request(port, NlaPolicy::Require, None));
    let seen = collect(&client, &rx, is_final);
    assert_eq!(server.join().unwrap(), None, "no TLS handshake");
    assert!(!asked_password(&seen));
    assert_eq!(
        failure_phase(&seen),
        Some((FailKind::NlaNotOffered, FailPhase::X224))
    );
}

#[test]
fn plaintext_before_tls_is_refused_on_both_paths() {
    // Bytes in clear between the Connection Confirm and the TLS handshake (STARTTLS injection): never parsed as if
    // they had come through the verified TLS connection, even with the pinned certificate.
    for (security, protocol) in [
        (NlaPolicy::Require, PROTOCOL_HYBRID),
        (NlaPolicy::Prefer, PROTOCOL_SSL),
    ] {
        let cert = self_signed();
        let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
        let (port, server) = fake_tls_with(cert, protocol, b"\x30\x82\x01\x00injected");
        let (client, rx) = start(request(port, security, Some(pin)));
        let seen = collect(&client, &rx, |u| {
            is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
        });
        let _ = server.join();
        assert!(!asked_password(&seen), "{security:?}: {seen:?}");
        match seen.iter().find_map(|u| match u {
            Update::Event(Event::Failed {
                kind,
                phase: FailPhase::X224,
                message,
            }) => Some((*kind, message.clone())),
            _ => None,
        }) {
            Some((FailKind::Protocol, m)) => assert!(m.contains("before the TLS handshake"), "{m}"),
            other => {
                panic!("{security:?}: expected the plaintext refusal, got {other:?} / {seen:?}")
            }
        }
    }
}

#[test]
fn a_password_sent_before_the_helper_asked_is_discarded() {
    let cert = self_signed();
    let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start(request(port, NlaPolicy::Require, Some(pin)));
    // A stale answer (an earlier connection's keychain read) arrives before the certificate check.
    client.send(&password(0));
    let seen = collect(&client, &rx, |u| {
        is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
    });
    assert!(asked_password(&seen), "{seen:?}");
    // Nobody answers the real request: nothing may reach the server.
    std::thread::sleep(Duration::from_millis(1500));
    client.disconnect();
    drop(client);
    let app = server.join().unwrap();
    assert!(
        !app.is_some_and(|n| n > 0),
        "the early password must not be used for CredSSP ({app:?})"
    );
}

#[test]
fn a_password_for_another_request_is_refused() {
    let cert = self_signed();
    let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start(request(port, NlaPolicy::Require, Some(pin)));
    let seen = collect(&client, &rx, |u| {
        is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
    });
    let nonce = nonce_of(&seen).unwrap_or_else(|| panic!("{seen:?}"));
    client.send(&password(nonce.wrapping_add(1)));
    let seen = collect(&client, &rx, is_final);
    assert_eq!(failure(&seen), Some(FailKind::Engine), "{seen:?}");
    let app = server.join().unwrap();
    assert!(!app.is_some_and(|n| n > 0), "nothing sent ({app:?})");
}

/// Issue #471: an empty password reaches CredSSP only when the user said the account has none.
#[test]
fn an_empty_password_signs_in_with_nla_only_when_it_was_meant() {
    for blank in [false, true] {
        let cert = self_signed();
        let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
        let (port, server) = fake_tls(cert);
        let (client, rx) = start(request(port, NlaPolicy::Require, Some(pin)));
        let seen = collect(&client, &rx, |u| {
            is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
        });
        let nonce = nonce_of(&seen).unwrap_or_else(|| panic!("{seen:?}"));
        client.send(&Command::Password {
            nonce,
            secret: SecretText(Zeroizing::new(String::new())),
            blank,
        });
        let seen = collect(&client, &rx, is_final);
        let app = server.join().unwrap();
        assert_eq!(app.is_some_and(|n| n > 0), blank, "{app:?} {seen:?}");
        if !blank {
            assert_eq!(failure(&seen), Some(FailKind::Engine), "{seen:?}");
        }
    }
}

/// Starts the helper directly (not through `Client`, whose reaper would kill it): Hello + Connect on stdin.
fn spawn_raw(req: ConnectRequest) -> (std::process::Child, std::process::ChildStdin) {
    use myxterm_rdp::proto::VERSION;
    let mut child = std::process::Command::new(ENGINE)
        .arg("--engine")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin
        .write_all(&Command::Hello { version: VERSION }.encode())
        .unwrap();
    stdin
        .write_all(&Command::Connect(Box::new(req)).encode())
        .unwrap();
    (child, stdin)
}

fn exits_within(child: &mut std::process::Child, d: Duration) -> bool {
    let deadline = std::time::Instant::now() + d;
    while std::time::Instant::now() < deadline {
        if let Ok(Some(_)) = child.try_wait() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

#[test]
fn engine_exits_when_the_app_goes_away_at_every_connect_stage() {
    // 1. Waiting for the X.224 Connection Confirm (the server never answers).
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (mut child, stdin) = spawn_raw(request(port, NlaPolicy::Require, None));
    let _held = l.accept().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(stdin);
    assert!(
        exits_within(&mut child, Duration::from_secs(6)),
        "X.224 stage"
    );

    // 2. In the TLS handshake (the server confirms, then never speaks TLS).
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (mut child, stdin) = spawn_raw(request(port, NlaPolicy::Require, None));
    let (mut s, _) = l.accept().unwrap();
    let _ = read_tpkt(&mut s);
    s.write_all(&confirm(2, PROTOCOL_HYBRID)).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(stdin);
    assert!(
        exits_within(&mut child, Duration::from_secs(6)),
        "TLS stage"
    );
    drop(s);

    // 2b. A flood of input nobody drains (the connect never reads it), then EOF: the stdin thread must not be
    //     stuck behind the full queue.
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (mut child, mut stdin) = spawn_raw(request(port, NlaPolicy::Require, None));
    let _held = l.accept().unwrap();
    let flood: Vec<u8> = (0..1500u16)
        .flat_map(|i| Command::MouseMove { x: i, y: i }.encode().to_vec())
        .collect();
    stdin.write_all(&flood).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    drop(stdin);
    assert!(
        exits_within(&mut child, Duration::from_secs(6)),
        "flooded queue"
    );

    // 3. Waiting for the password (certificate verified, nobody answers).
    let cert = self_signed();
    let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (mut child, stdin) = spawn_raw(request(port, NlaPolicy::Require, Some(pin)));
    std::thread::sleep(Duration::from_millis(1000));
    drop(stdin);
    assert!(
        exits_within(&mut child, Duration::from_secs(6)),
        "password stage"
    );
    let _ = server.join();
}

/// The request of a session whose bytes this test carries, as the app does for one that goes through an SSH session.
fn relayed(policy: NlaPolicy, pin: Option<[u8; 32]>) -> ConnectRequest {
    ConnectRequest {
        relayed: true,
        address_host: String::new(),
        address_port: 0,
        ..request(0, policy, pin)
    }
}

/// Starts the helper and carries its bytes to `port`.
fn start_relayed(req: ConnectRequest, port: u16) -> (Client, Receiver<()>) {
    let (tx, rx) = channel();
    let (client, relay) = Client::spawn_relayed(
        Path::new(ENGINE),
        req,
        Box::new(move || {
            let _ = tx.send(());
        }),
    )
    .expect("spawn engine");
    let to = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let from = to.try_clone().unwrap();
    std::thread::spawn({
        let relay = relay.clone();
        move || {
            relay.pump_out(from);
            relay.end();
        }
    });
    std::thread::spawn(move || {
        let _ = relay.pump_in(&to);
        let _ = to.shutdown(std::net::Shutdown::Write);
    });
    (client, rx)
}

/// PROTO-113: TLS runs from the helper to the computer itself, through whatever the app carries it over, so the
/// certificate is checked against the computer's name there, too, and nothing follows before the decision.
#[test]
fn a_relayed_session_checks_the_computers_own_certificate() {
    let cert = self_signed();
    let fp = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start_relayed(relayed(NlaPolicy::Require, None), port);
    let seen = collect(&client, &rx, is_final);
    assert_eq!(server.join().unwrap(), None, "no CredSSP bytes");
    assert!(!asked_password(&seen), "{seen:?}");
    let shown = seen.iter().find_map(|u| match u {
        Update::Event(Event::CertUntrusted(info)) => Some(info.sha256),
        _ => None,
    });
    assert_eq!(shown, Some(fp), "{seen:?}");

    let cert = self_signed();
    let pin = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, server) = fake_tls(cert);
    let (client, rx) = start_relayed(relayed(NlaPolicy::Require, Some(pin)), port);
    let seen = collect(&client, &rx, |u| {
        is_final(u) || matches!(u, Update::Event(Event::NeedPassword { .. }))
    });
    let nonce = nonce_of(&seen).unwrap_or_else(|| panic!("{seen:?}"));
    client.send(&password(nonce));
    let app_bytes = server.join().unwrap();
    assert!(app_bytes.is_some_and(|n| n > 0), "CredSSP started");
}

/// A relayed session has no address and no gateway: a request with one is refused and nothing is ever dialled.
#[test]
fn a_relayed_session_never_dials() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let mut with_address = relayed(NlaPolicy::Require, None);
    with_address.address_host = "127.0.0.1".into();
    with_address.address_port = port;
    let (client, rx) = start(with_address);
    let seen = collect(&client, &rx, is_final);
    assert_eq!(failure(&seen), Some(FailKind::Engine), "{seen:?}");
    assert!(l.accept().is_err(), "it dialled");

    // The server's side ends before a word: the end of the stream, not a hang.
    let (client, relay) = Client::spawn_relayed(
        Path::new(ENGINE),
        relayed(NlaPolicy::Require, None),
        Box::new(|| {}),
    )
    .unwrap();
    std::thread::spawn({
        let relay = relay.clone();
        move || {
            relay.pump_out(&b"\x03"[..]);
            relay.end();
        }
    });
    let (_tx, rx) = channel();
    let seen = collect(&client, &rx, is_final);
    assert_eq!(
        failure_phase(&seen),
        Some((FailKind::Network, FailPhase::X224)),
        "{seen:?}"
    );
}
