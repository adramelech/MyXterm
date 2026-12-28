//! SSH certificates (SSH-006) end to end: host certificates and `@cert-authority`, user certificates from files and the
//! agent, against the in-process server and, where the machine has one, against OpenSSH's own `sshd` on loopback.

mod support;

use myxterm_ssh::{
    AgentConnectSpec, AgentSource, Answer, CertFileProblem, CertProblem, CertifiedHold,
    ConnectConfig, Error, HopConfig, HostKeyPin, HostKeyStatus, KnownHosts, Notice, PromptKind,
    PromptKindTag, connect,
};
use russh::MethodKind;
use russh::keys::ssh_key::certificate::{Builder, CertType};
use russh::keys::ssh_key::{Certificate, PrivateKey};
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

const USER: &str = "tester";
const HOST: &str = "127.0.0.1";
/// The host-key seed, the host authority, the user's key and the user authority.
const HOST_SEED: u8 = 1;
const HOST_CA: u8 = 50;
const USER_SEED: u8 = 60;
const USER_CA: u8 = 70;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn cert(
    of: &PrivateKey,
    ca: u8,
    kind: CertType,
    names: &[&str],
    (from, to): (i64, i64),
) -> Certificate {
    let at = |d: i64| now().checked_add_signed(d).unwrap();
    let mut b = Builder::new(
        vec![3; 16],
        of.public_key().key_data().clone(),
        at(from),
        at(to),
    )
    .unwrap();
    b.cert_type(kind).unwrap();
    b.key_id("test cert").unwrap();
    for n in names {
        b.valid_principal(*n).unwrap();
    }
    if names.is_empty() {
        b.all_principals_valid().unwrap();
    }
    b.extension("permit-pty", "").unwrap();
    b.extension("permit-port-forwarding", "").unwrap();
    b.sign(&ed25519(ca)).unwrap()
}

const VALID: (i64, i64) = (-3600, 3600);
const EXPIRED: (i64, i64) = (-7200, -3600);

fn host_cert(names: &[&str], when: (i64, i64)) -> Certificate {
    cert(&ed25519(HOST_SEED), HOST_CA, CertType::Host, names, when)
}

/// A password server that can present `certs`.
fn server(certs: Vec<Certificate>) -> TestServer {
    TestServer::start(
        HOST_SEED,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw1".into()),
            host_certificates: certs,
            ..Default::default()
        },
    )
}

struct Files {
    dir: tempfile::TempDir,
    kh: PathBuf,
}

fn known(text: &str) -> Files {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    std::fs::write(&kh, text).unwrap();
    Files { dir, kh }
}

/// `@cert-authority * <the host authority>`.
fn authority() -> String {
    format!(
        "@cert-authority * {}\n",
        host_key_of(&ed25519(HOST_CA)).to_openssh()
    )
}

fn cfg(server: &TestServer, f: &Files) -> ConnectConfig {
    let mut c = ConnectConfig::new(
        HopConfig::new(HOST, server.port(), USER),
        vec![f.kh.clone()],
    );
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    c
}

fn host_notices(b: &ScriptBroker) -> Vec<CertProblem> {
    b.notices()
        .into_iter()
        .filter_map(|(_, n)| match n {
            Notice::HostCertificateNotUsed(p) => Some(p),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------------------------------
// Host certificates

#[tokio::test]
async fn a_certified_host_connects_without_a_question_and_gets_the_stored_password() {
    let server = server(vec![host_cert(&[HOST], VALID)]);
    let f = known(&authority());
    let broker = ScriptBroker::new(vec![password("pw1")]);
    let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
    let seen = broker.seen();
    assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);
    assert_eq!(seen[0].host_key_status, Some(HostKeyStatus::Certified));
    assert!(seen[0].may_release_stored_secret());
    let hop = &conn.hops()[0];
    assert_eq!(hop.host_key, server.host_key, "the certified key");
    let c = hop.host_certificate.as_ref().unwrap();
    assert_eq!((c.line.line, &c.line.path, &c.hold), (1, &f.kh, &None));
    assert_eq!(c.summary.key_id, "test cert");
    assert!(host_notices(&broker).is_empty());
    assert_eq!(
        std::fs::read_to_string(&f.kh).unwrap(),
        authority(),
        "nothing written"
    );
}

#[tokio::test]
async fn a_recorded_key_that_differs_or_a_pattern_name_withholds_the_stored_password() {
    let other = host_key_of(&ed25519(9)).to_openssh();
    for (names, recorded, want) in [
        (&[HOST][..], true, CertifiedHold::KeyDiffers { line: 2 }),
        (&["127.0.0.*"][..], false, CertifiedHold::PatternName),
    ] {
        let server = server(vec![host_cert(names, VALID)]);
        let mut text = authority();
        if recorded {
            text += &format!("[{HOST}]:{} {other}\n", server.port());
        }
        let f = known(&text);
        let broker = ScriptBroker::new(vec![password("pw1")]);
        let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
        let p = &broker.seen()[0];
        assert_eq!(p.host_key_status, Some(HostKeyStatus::CertifiedUnproven));
        assert!(!p.may_release_stored_secret() && !p.may_release_own_secret());
        assert!(!p.host_key_status.unwrap().may_be_pinned());
        let c = conn.hops()[0].host_certificate.clone().unwrap();
        assert_eq!(c.hold, Some(want));
    }
}

/// What the first-use question says for a covered host, or the error when there is none. Nothing is accepted.
async fn covered(server: &TestServer, text: &str) -> Result<(CertProblem, bool), Error> {
    let f = known(text);
    let broker = ScriptBroker::new(vec![
        (PromptKindTag::HostKey, Answer::SkipKey),
        password("pw1"),
    ]);
    let err = connect(cfg(server, &f), broker.clone()).await.unwrap_err();
    assert_eq!(server.count("auth:"), 0, "nothing sent before trust");
    match broker.seen().first().map(|p| p.kind.clone()) {
        Some(PromptKind::HostKey {
            authority: Some(gap),
            fingerprint,
            ..
        }) => {
            assert_eq!(fingerprint, server.host_key.fingerprint());
            Ok((gap.problem.clone(), gap.may_save()))
        }
        Some(other) => panic!("an ordinary question: {other:?}"),
        None => Err(err),
    }
}

#[tokio::test]
async fn a_covered_host_without_a_good_certificate_is_a_warned_question() {
    let foreign = cert(&ed25519(HOST_SEED), 99, CertType::Host, &[HOST], VALID);
    for (certs, may_save) in [
        (vec![], true),
        (vec![foreign], true),
        (vec![host_cert(&[HOST], EXPIRED)], false),
        (vec![host_cert(&[HOST], (3600, 7200))], false),
        (vec![host_cert(&["web2.example"], VALID)], false),
        (vec![host_cert(&[], VALID)], false),
    ] {
        let server = server(certs);
        let (problem, save) = covered(&server, &authority()).await.unwrap();
        assert_eq!(save, may_save, "{problem:?}");
        assert_eq!(save, !problem.from_named_authority());
    }
}

/// A user's certificate as the host's is not even a question any more (GHSA-x27v-4rm5-89m6): refused in words, nothing
/// asked, nothing sent. Until russh 0.66 it was the warned question above.
#[tokio::test]
async fn a_user_certificate_never_stands_for_a_host() {
    let user_cert = cert(&ed25519(HOST_SEED), HOST_CA, CertType::User, &[HOST], VALID);
    let server = server(vec![user_cert]);
    let f = known(&authority());
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let e = connect(cfg(&server, &f), broker.clone()).await.unwrap_err();
    assert!(matches!(e, Error::HostCertificateWrongType { .. }), "{e}");
    assert!(e.to_string().contains("isn't one for hosts"), "{e}");
    assert!(broker.seen().is_empty(), "nobody was asked");
    assert_eq!(server.count("auth:"), 0, "nothing sent");
    assert_eq!(std::fs::read_to_string(&f.kh).unwrap(), authority());
}

#[tokio::test]
async fn the_warned_question_comes_whatever_form_the_authority_line_has() {
    let server = server(vec![]);
    let ca = host_key_of(&ed25519(HOST_CA)).to_openssh();
    for pattern in [HOST.to_string(), format!("[{HOST}]:{}", server.port())] {
        let (p, _) = covered(&server, &format!("@cert-authority {pattern} {ca}\n"))
            .await
            .unwrap();
        assert_eq!(p, CertProblem::NotPresented);
    }
    let (p, _) = covered(
        &server,
        &format!("@cert-authority {HOST} ssh-ed25519 AAAA\n"),
    )
    .await
    .unwrap();
    assert_eq!(p, CertProblem::AuthorityUnreadable);
}

#[tokio::test]
async fn a_revoked_authority_or_key_and_a_wrong_signature_are_refused_without_a_question() {
    let good = host_cert(&[HOST], VALID);
    let first = server(vec![good.clone()]);
    for seed in [HOST_CA, HOST_SEED] {
        let text = format!(
            "{}@revoked {HOST} {}\n",
            authority(),
            host_key_of(&ed25519(seed)).to_openssh()
        );
        let e = covered(&first, &text).await.unwrap_err();
        assert!(matches!(e, Error::HostKeyRevoked { .. }), "{e}");
    }
    let mut raw = good.to_bytes().unwrap();
    *raw.last_mut().unwrap() ^= 1;
    let forged = server(vec![Certificate::from_bytes(&raw).unwrap()]);
    let e = covered(&forged, &authority()).await.unwrap_err();
    assert!(
        e.to_string()
            .contains("the signature on its certificate doesn't verify"),
        "{e}"
    );
}

#[tokio::test]
async fn a_certificate_that_cannot_be_read_ends_in_words_after_one_connection() {
    // A key ID full of certificate names trips russh's nesting limit: the blob never parses.
    let k = ed25519(HOST_SEED);
    let mut b = Builder::new(
        vec![3; 16],
        k.public_key().key_data().clone(),
        now() - 60,
        now() + 60,
    )
    .unwrap();
    b.cert_type(CertType::Host).unwrap();
    b.key_id("-cert-v01@".repeat(40)).unwrap();
    b.valid_principal(HOST).unwrap();
    let server = server(vec![b.sign(&ed25519(HOST_CA)).unwrap()]);
    let e = covered(&server, &authority()).await.unwrap_err();
    assert!(matches!(e, Error::HostCertificateUnreadable { .. }), "{e}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(server.count("session:end") <= 1, "never tried again");
}

#[tokio::test]
async fn a_recorded_key_connects_and_only_a_presented_certificate_is_talked_about() {
    for (certs, notices) in [(vec![], 0), (vec![host_cert(&[HOST], EXPIRED)], 1)] {
        let server = server(certs);
        let f = known(&authority());
        KnownHosts::add_under_authority(&f.kh, HOST, server.port(), &server.host_key, false)
            .unwrap();
        let broker = ScriptBroker::new(vec![password("pw1")]);
        let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
        assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Known);
        assert_eq!(host_notices(&broker).len(), notices);
    }
}

#[tokio::test]
async fn a_changed_key_is_refused_though_an_authority_covers_the_host() {
    let server = server(vec![host_cert(&[HOST], EXPIRED)]);
    let text = format!(
        "{}[{HOST}]:{} {}\n",
        authority(),
        server.port(),
        host_key_of(&ed25519(9)).to_openssh()
    );
    let e = covered(&server, &text).await.unwrap_err();
    assert!(matches!(e, Error::HostKeyChanged { .. }), "{e}");
    // SSH_CERTIFICATES_CODE_R1 M1: it also says what is wrong with the certificate the key came in.
    assert!(
        e.to_string().contains(
            "presented a certificate for that key, which doesn't count: by this computer's clock it expired on 20"
        ),
        "{e}"
    );
}

/// SSH_CERTIFICATES_CODE_R1 M1: the host's recorded key is an ECDSA one and its certificate is for its Ed25519 key. The
/// recorded key is asked for and connects as before, whatever the certificate is worth.
#[tokio::test]
async fn a_recorded_key_of_another_type_is_not_a_changed_key() {
    let ecdsa = PrivateKey::random(
        &mut russh::keys::key::safe_rng(),
        russh::keys::Algorithm::Ecdsa {
            curve: russh::keys::EcdsaCurve::NistP256,
        },
    )
    .unwrap();
    let foreign = cert(&ed25519(HOST_SEED), 99, CertType::Host, &[HOST], VALID);
    for c in [
        host_cert(&[HOST], VALID),
        host_cert(&[HOST], EXPIRED),
        foreign,
    ] {
        let server = TestServer::start(
            HOST_SEED,
            ServerOpts {
                methods: vec![MethodKind::Password],
                password: Some("pw1".into()),
                host_certificates: vec![c],
                second_host_key: Some(ecdsa.clone()),
                ..Default::default()
            },
        );
        let recorded = host_key_of(&ecdsa);
        let f = known(&format!(
            "{}[{HOST}]:{} {}\n",
            authority(),
            server.port(),
            recorded.to_openssh()
        ));
        let broker = ScriptBroker::new(vec![password("pw1")]);
        let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
        assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Known);
        assert_eq!(conn.hops()[0].host_key, recorded);
        assert_eq!(broker.kinds(), vec![(0, PromptKindTag::Password)]);
        assert!(broker.seen()[0].may_release_stored_secret());
        assert!(host_notices(&broker).is_empty());
        assert_eq!(server.count("auth:password"), 1);
    }
}

/// R1 M2: a key the person replaced a moment ago stays "just replaced", certificate or not.
#[tokio::test]
async fn a_just_replaced_key_gets_no_stored_password_though_it_is_certified() {
    let server = server(vec![host_cert(&[HOST], VALID)]);
    let f = known(&authority());
    let mut c = cfg(&server, &f);
    c.replaced_host_keys = vec![myxterm_ssh::ReplacedHost {
        host: HOST.into(),
        port: server.port(),
    }];
    let broker = ScriptBroker::new(vec![password("pw1")]);
    connect(c, broker.clone()).await.unwrap();
    let p = &broker.seen()[0];
    assert_eq!(p.host_key_status, Some(HostKeyStatus::JustReplaced));
    assert!(!p.may_release_stored_secret());
}

#[tokio::test]
async fn an_unreadable_recorded_line_holds_a_certified_host_and_is_called_that() {
    let server = server(vec![host_cert(&[HOST], VALID)]);
    let f = known(&format!(
        "{}[{HOST}]:{} ssh-ed25519 AAAA\n",
        authority(),
        server.port()
    ));
    let broker = ScriptBroker::new(vec![password("pw1")]);
    let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
    assert!(!broker.seen()[0].may_release_stored_secret());
    let hold = conn.hops()[0]
        .host_certificate
        .clone()
        .unwrap()
        .hold
        .unwrap();
    assert_eq!(hold, CertifiedHold::LineUnreadable { line: 2 });
    assert!(
        hold.to_string().ends_with("its key can't be read"),
        "{hold}"
    );
}

#[tokio::test]
async fn trusting_once_under_an_authority_releases_no_stored_password() {
    let server = server(vec![host_cert(&[HOST], EXPIRED)]);
    let f = known(&authority());
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
    assert_eq!(
        conn.hops()[0].host_key_status,
        HostKeyStatus::AcceptedFirstUse
    );
    assert!(!broker.seen()[1].may_release_stored_secret());
}

#[tokio::test]
async fn a_host_no_authority_covers_is_asked_about_as_before() {
    // The server has a certificate; nobody asks for it.
    let server = server(vec![host_cert(&[HOST], VALID)]);
    let f = known(&authority().replace('*', "other.example"));
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let conn = connect(cfg(&server, &f), broker.clone()).await.unwrap();
    assert!(matches!(
        broker.seen()[0].kind,
        PromptKind::HostKey {
            authority: None,
            ..
        }
    ));
    assert!(conn.hops()[0].host_certificate.is_none());
}

#[tokio::test]
async fn an_authority_never_widens_a_pin() {
    let server = server(vec![host_cert(&[HOST], VALID)]);
    let f = known(&authority());
    let pinned = |key| {
        ConnectConfig::for_agent(AgentConnectSpec {
            target: HopConfig::new(HOST, server.port(), USER),
            jumps: Vec::new(),
            known_hosts: vec![f.kh.clone()],
            agent: AgentSource::Disabled,
            proxy: None,
            pinned_host_keys: vec![HostKeyPin::new(key)],
        })
    };
    let e = connect(pinned(host_key_of(&ed25519(9))), ScriptBroker::new(vec![]))
        .await
        .unwrap_err();
    assert!(matches!(e, Error::HostKeyPinMismatch { .. }), "{e}");
    let conn = connect(
        pinned(server.host_key.clone()),
        ScriptBroker::new(vec![password("pw1")]),
    )
    .await
    .unwrap();
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Pinned);
    assert!(
        conn.hops()[0].host_certificate.is_none(),
        "no certificate was asked for"
    );
}

#[tokio::test]
async fn a_jump_host_is_certified_on_its_own() {
    let jump = server(vec![host_cert(&[HOST], VALID)]);
    let target = TestServer::start(
        2,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw2".into()),
            ..Default::default()
        },
    );
    let ca = host_key_of(&ed25519(HOST_CA)).to_openssh();
    let f = known(&format!("@cert-authority [{HOST}]:{} {ca}\n", jump.port()));
    let mut c = cfg(&target, &f);
    c.jumps = vec![HopConfig::new(HOST, jump.port(), USER)];
    let broker = ScriptBroker::new(vec![password("pw1"), accept_host(), password("pw2")]);
    let conn = connect(c, broker.clone()).await.unwrap();
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Certified);
    assert_eq!(
        conn.hops()[1].host_key_status,
        HostKeyStatus::AcceptedFirstUse
    );
    let last = broker.seen().pop().unwrap();
    assert!(last.hop.is_target() && !last.may_release_stored_secret());
}

// ---------------------------------------------------------------------------------------------------------------------
// User certificates

fn user_cert(ca: u8, names: &[&str], when: (i64, i64)) -> Certificate {
    cert(&ed25519(USER_SEED), ca, CertType::User, names, when)
}

/// A server that takes certificates of the user authority, and the plain key `plain` too.
fn cert_server(plain: Option<&PrivateKey>) -> TestServer {
    TestServer::start(
        HOST_SEED,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            user_authority: Some(ed25519(USER_CA).public_key().clone()),
            accepted_key: plain.map(|k| k.public_key().clone()),
            ..Default::default()
        },
    )
}

/// The user's key file (and the certificate beside it, if given), the server's key recorded.
fn user_files(server: &TestServer, beside: Option<&Certificate>) -> (Files, PathBuf) {
    let f = known("");
    KnownHosts::add(&f.kh, HOST, server.port(), &server.host_key, false).unwrap();
    let key = write_key(f.dir.path(), "id_test", &ed25519(USER_SEED));
    if let Some(c) = beside {
        write_cert(f.dir.path(), "id_test-cert.pub", c);
    }
    (f, key)
}

fn write_cert(dir: &Path, name: &str, c: &Certificate) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, c.to_openssh().unwrap() + "\n").unwrap();
    p
}

/// The public-key attempts the server decided on, in order.
fn attempts(server: &TestServer) -> Vec<String> {
    server
        .events()
        .into_iter()
        .filter(|e| e.starts_with("auth:certificate") || e.starts_with("auth:publickey"))
        .collect()
}

#[tokio::test]
async fn a_certificate_beside_the_key_signs_in_and_is_described() {
    let server = cert_server(Some(&ed25519(USER_SEED)));
    let (f, key) = user_files(&server, Some(&user_cert(USER_CA, &[USER, "ops"], VALID)));
    let mut c = cfg(&server, &f);
    c.target.identity_files = vec![key];
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    assert_eq!(attempts(&server), ["auth:certificate:test cert:ok"]);
    let text = conn.hops()[0]
        .user_certificate
        .as_ref()
        .unwrap()
        .used_text();
    assert!(
        text.starts_with(
            "Signed in with the certificate \"test cert\" (id_test-cert.pub), for tester, ops, valid until "
        ),
        "{text}"
    );
}

#[tokio::test]
async fn a_refused_certificate_is_explained_and_the_plain_key_still_signs_in() {
    let server = cert_server(Some(&ed25519(USER_SEED)));
    // Looks fine from here, but of an authority the server doesn't know.
    let (f, key) = user_files(&server, Some(&user_cert(71, &[USER], VALID)));
    let mut c = cfg(&server, &f);
    c.target.identity_files = vec![key];
    let broker = ScriptBroker::new(vec![]);
    let conn = connect(c, broker.clone()).await.unwrap();
    assert!(conn.hops()[0].user_certificate.is_none());
    assert_eq!(
        attempts(&server).last().unwrap(),
        "auth:publickey:tester:ok"
    );
    assert!(broker.notices().iter().any(|(_, n)| matches!(
        n,
        Notice::CertificateRefused(c) if c.refused_text().contains("may not trust the authority")
    )));
}

#[tokio::test]
async fn an_expired_or_foreign_certificate_fails_with_its_reason_not_only_permission_denied() {
    for (cert, want) in [
        (
            user_cert(USER_CA, &[USER], EXPIRED),
            "By this computer's clock it expired on 20",
        ),
        (
            user_cert(USER_CA, &[USER], (3600, 7200)),
            "it is valid only from 20",
        ),
        (
            user_cert(USER_CA, &["alice"], VALID),
            "It is for alice and you sign in as tester",
        ),
        (user_cert(USER_CA, &[], VALID), "It names nobody it is for"),
        (
            user_cert(71, &[USER], VALID),
            "may not trust the authority that signed it (SHA256:",
        ),
    ] {
        let server = cert_server(None);
        let (f, key) = user_files(&server, Some(&cert));
        let mut c = cfg(&server, &f);
        c.target.identity_files = vec![key];
        let e = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
        assert!(matches!(e, Error::AuthFailed { .. }), "{e}");
        assert!(e.to_string().contains(want), "{want}: {e}");
    }
}

#[tokio::test]
async fn expired_certificates_beside_keys_never_use_up_the_offers_of_plain_keys() {
    let server = cert_server(Some(&ed25519(63)));
    let (f, _) = user_files(&server, None);
    let mut c = cfg(&server, &f);
    for seed in 60..64 {
        let k = ed25519(seed);
        let name = format!("id_{seed}");
        c.target
            .identity_files
            .push(write_key(f.dir.path(), &name, &k));
        write_cert(
            f.dir.path(),
            &format!("{name}-cert.pub"),
            &cert(&k, USER_CA, CertType::User, &[USER], EXPIRED),
        );
    }
    c.max_key_offers = 5;
    connect(c, ScriptBroker::new(vec![])).await.unwrap();
    assert_eq!(
        attempts(&server).last().unwrap(),
        "auth:publickey:tester:ok"
    );
}

/// SSH_CERTIFICATES_CODE_R1 S1: certificates that look good here, of an authority the server doesn't know, cost one
/// offer: after the first refusal the others wait behind the plain keys.
#[tokio::test]
async fn one_refused_authority_does_not_use_up_the_offers_of_plain_keys() {
    let server = cert_server(Some(&ed25519(62)));
    let (f, _) = user_files(&server, None);
    let mut c = cfg(&server, &f);
    for seed in 60..63 {
        let k = ed25519(seed);
        let name = format!("id_{seed}");
        c.target
            .identity_files
            .push(write_key(f.dir.path(), &name, &k));
        write_cert(
            f.dir.path(),
            &format!("{name}-cert.pub"),
            &cert(&k, 71, CertType::User, &[USER], VALID),
        );
    }
    c.max_key_offers = 4;
    connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let certificates = attempts(&server)
        .iter()
        .filter(|a| a.starts_with("auth:certificate"))
        .count();
    assert_eq!(certificates, 1, "{:?}", attempts(&server));
}

/// SSH_CERTIFICATES_CODE_R1 S8: a certificate that was only the first factor is still named.
#[tokio::test]
async fn a_certificate_before_a_second_factor_is_named() {
    let server = TestServer::start(
        HOST_SEED,
        ServerOpts {
            methods: vec![MethodKind::PublicKey],
            password: Some("pw1".into()),
            user_authority: Some(ed25519(USER_CA).public_key().clone()),
            certificate_then_password: true,
            ..Default::default()
        },
    );
    let (f, key) = user_files(&server, Some(&user_cert(USER_CA, &[USER], VALID)));
    let mut c = cfg(&server, &f);
    c.target.identity_files = vec![key];
    let conn = connect(c, ScriptBroker::new(vec![password("pw1")]))
        .await
        .unwrap();
    let used = conn.hops()[0].user_certificate.clone().unwrap();
    assert_eq!(used.source, "id_test-cert.pub");
}

#[tokio::test]
async fn a_chosen_certificate_goes_first_and_the_one_beside_the_key_is_left_alone() {
    let server = cert_server(None);
    let beside = user_cert(71, &[USER], VALID);
    let (f, key) = user_files(&server, Some(&beside));
    let mut c = cfg(&server, &f);
    c.target.identity_files = vec![write_key(f.dir.path(), "id_other", &ed25519(61)), key];
    c.target.certificate_files = vec![write_cert(
        f.dir.path(),
        "chosen.pub",
        &user_cert(USER_CA, &[USER], VALID),
    )];
    let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
    let used = conn.hops()[0].user_certificate.clone().unwrap();
    assert_eq!(used.source, "chosen.pub");
}

#[tokio::test]
async fn certificates_that_are_never_offered_say_why() {
    let server = cert_server(None);
    let (f, key) = user_files(&server, None);
    let other = cert(&ed25519(61), USER_CA, CertType::User, &[USER], VALID);
    let chosen = vec![
        write_cert(f.dir.path(), "host.pub", &host_cert(&[HOST], VALID)),
        write_cert(f.dir.path(), "other.pub", &other),
        f.dir.path().join("missing.pub"),
        key.clone(),
    ];
    let mut c = cfg(&server, &f);
    c.target.identity_files = vec![key.clone()];
    c.target.certificate_files = chosen;
    let broker = ScriptBroker::new(vec![]);
    let e = connect(c, broker.clone()).await.unwrap_err().to_string();
    let mut said: Vec<_> = broker
        .notices()
        .into_iter()
        .filter_map(|(_, n)| match n {
            Notice::CertificateNotUsed { name, problem } => Some((name, problem)),
            _ => None,
        })
        .collect();
    said.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        said,
        [
            ("host.pub".to_string(), CertFileProblem::HostCertificate),
            ("id_test".to_string(), CertFileProblem::Unreadable),
            ("missing.pub".to_string(), CertFileProblem::NotFound),
            ("other.pub".to_string(), CertFileProblem::NoKey),
        ]
    );
    assert!(
        e.contains("certificate host.pub (not used: it is a host certificate)"),
        "{e}"
    );

    // Beside a key it doesn't belong to.
    write_cert(f.dir.path(), "id_test-cert.pub", &other);
    let mut c = cfg(&server, &f);
    c.target.identity_files = vec![key];
    let e = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
    assert!(
        e.to_string().contains("(not used: it is for another key)"),
        "{e}"
    );
}

// ---------------------------------------------------------------------------------------------------------------------
// The agent, and OpenSSH's own server

#[cfg(unix)]
mod openssh {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::process::{Child, Command, Stdio};

    struct Kill(Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn run(program: &str, args: &[&str], dir: &Path) -> bool {
        Command::new(program)
            .args(args)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// A private agent on its own socket (never the developer's) holding the keys in `files` (with the certificates
    /// beside them).
    fn agent(dir: &Path, files: &[&str]) -> Option<(Kill, PathBuf)> {
        let sock = dir.join("agent");
        let child = Command::new("ssh-agent")
            .args(["-D", "-a"])
            .arg(&sock)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let agent = Kill(child);
        for _ in 0..100 {
            if sock.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        for f in files {
            let p = dir.join(f);
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
            let ok = Command::new("ssh-add")
                .arg(&p)
                .env("SSH_AUTH_SOCK", &sock)
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "ssh-add {f}");
        }
        Some((agent, sock))
    }

    #[tokio::test]
    async fn a_certificate_in_the_agent_goes_before_its_plain_key() {
        let server = cert_server(Some(&ed25519(USER_SEED)));
        let (f, _) = user_files(&server, Some(&user_cert(USER_CA, &[USER], VALID)));
        let Some((_agent, sock)) = agent(f.dir.path(), &["id_test"]) else {
            eprintln!("SKIP: no ssh-agent");
            return;
        };
        let mut c = cfg(&server, &f);
        c.agent = AgentSource::Path(sock);
        let fp = host_key_of(&ed25519(USER_SEED)).fingerprint();
        // Both ways to name keys: the agent's own order, and by fingerprint (which the certificate shares).
        for wanted in [vec![], vec![fp]] {
            c.target.identity_fingerprints = wanted;
            let conn = connect(c.clone(), ScriptBroker::new(vec![])).await.unwrap();
            assert_eq!(
                attempts(&server).last().unwrap(),
                "auth:certificate:test cert:ok"
            );
            let used = conn.hops()[0].user_certificate.clone().unwrap();
            assert_eq!(used.source, "SSH agent");
        }
    }

    #[tokio::test]
    async fn a_chosen_certificate_is_signed_by_the_agents_plain_key() {
        let server = cert_server(None);
        let (f, _) = user_files(&server, None);
        let Some((_agent, sock)) = agent(f.dir.path(), &["id_test"]) else {
            eprintln!("SKIP: no ssh-agent");
            return;
        };
        let mut c = cfg(&server, &f);
        c.agent = AgentSource::Path(sock);
        c.target.certificate_files = vec![write_cert(
            f.dir.path(),
            "chosen.pub",
            &user_cert(USER_CA, &[USER], VALID),
        )];
        let conn = connect(c, ScriptBroker::new(vec![])).await.unwrap();
        assert_eq!(
            conn.hops()[0].user_certificate.clone().unwrap().source,
            "chosen.pub"
        );
    }

    /// OpenSSH's `sshd` as an ordinary user on a free loopback port, with keys and certificates made by `ssh-keygen`
    /// in a temporary folder. It accepts only certificates of its user authority.
    struct Sshd {
        dir: tempfile::TempDir,
        port: u16,
        user: String,
        _child: Kill,
    }

    impl Sshd {
        /// `host`: the `ssh-keygen` arguments of the host certificate. `None` where the machine can't do it.
        fn start(host: &[&str]) -> Option<Sshd> {
            let skip = |why: &str| {
                if cfg!(target_os = "macos") {
                    panic!("macOS has everything needed: {why}");
                }
                eprintln!("SKIP: {why}");
                None
            };
            let sshd = Path::new("/usr/sbin/sshd");
            if !sshd.is_file() {
                return skip("no /usr/sbin/sshd");
            }
            let dir = tempfile::tempdir().unwrap();
            let d = dir.path();
            for (name, kind) in [
                ("ca_host", "ed25519"),
                ("ca_user", "ecdsa"),
                ("ca_other", "ed25519"),
                ("host", "ed25519"),
                ("id_ed", "ed25519"),
                ("id_rsa", "rsa"),
            ] {
                if !run("ssh-keygen", &["-q", "-t", kind, "-N", "", "-f", name], d) {
                    return skip("no ssh-keygen");
                }
            }
            let mut args = vec!["-q", "-s", "ca_host", "-I", "live host", "-h"];
            args.extend(host);
            args.push("host.pub");
            assert!(run("ssh-keygen", &args, d));
            let user = String::from_utf8(Command::new("id").arg("-un").output().unwrap().stdout)
                .unwrap()
                .trim()
                .to_string();
            let port = std::net::TcpListener::bind((HOST, 0))
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let p = d.display();
            std::fs::write(
                d.join("sshd.conf"),
                format!(
                    "Port {port}\nListenAddress {HOST}\nHostKey {p}/host\nHostCertificate {p}/host-cert.pub\n\
                     TrustedUserCAKeys {p}/ca_user.pub\nAuthorizedKeysFile none\nPidFile {p}/pid\nStrictModes no\n\
                     PasswordAuthentication no\nKbdInteractiveAuthentication no\n"
                ),
            )
            .unwrap();
            // Since 9.8 a server cuts off an address after a few refused sign-ins, which is what one test is made of. Older
            // ones don't know the word and don't start with it.
            let conf = d.join("sshd.conf");
            let plain = std::fs::read_to_string(&conf).unwrap();
            std::fs::write(&conf, format!("{plain}PerSourcePenalties no\n")).unwrap();
            let known = Command::new(sshd).arg("-t").arg("-f").arg(&conf).output();
            if !known.is_ok_and(|o| o.status.success()) {
                std::fs::write(&conf, plain).unwrap();
            }
            let child = Kill(
                Command::new(sshd)
                    .args(["-D", "-e", "-f"])
                    .arg(&conf)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .ok()?,
            );
            for _ in 0..100 {
                if std::net::TcpStream::connect((HOST, port)).is_ok() {
                    return Some(Sshd {
                        dir,
                        port,
                        user,
                        _child: child,
                    });
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            skip("sshd doesn't run as an ordinary user here")
        }

        /// Signs `key` (`id_ed`, `id_rsa`) with `ca` for `who`; the certificate lies beside the key.
        fn sign(&self, ca: &str, key: &str, who: &str, validity: &str) {
            let pubkey = format!("{key}.pub");
            let args = [
                "-q",
                "-s",
                ca,
                "-I",
                "live user",
                "-n",
                who,
                "-V",
                validity,
                &pubkey,
            ];
            assert!(run("ssh-keygen", &args, self.dir.path()));
        }

        /// known_hosts with the host authority, `extra` after it.
        fn config(&self, key: &str, extra: &str) -> ConnectConfig {
            let d = self.dir.path();
            let ca = std::fs::read_to_string(d.join("ca_host.pub")).unwrap();
            let kh = d.join("known_hosts");
            std::fs::write(&kh, format!("@cert-authority {HOST} {ca}{extra}")).unwrap();
            let mut c = ConnectConfig::new(HopConfig::new(HOST, self.port, &self.user), vec![kh]);
            c.agent = AgentSource::Disabled;
            c.timeout = Duration::from_secs(10);
            c.target.identity_files = vec![d.join(key)];
            c
        }
    }

    const GOOD_HOST: &[&str] = &["-n", HOST, "-V", "-1h:+1h"];

    #[tokio::test]
    async fn live_both_directions_with_ed25519_and_rsa_keys() {
        let Some(s) = Sshd::start(GOOD_HOST) else {
            return;
        };
        for key in ["id_ed", "id_rsa"] {
            s.sign("ca_user", key, &s.user, "-1h:+1h");
            let broker = ScriptBroker::new(vec![]);
            let conn = connect(s.config(key, ""), broker.clone())
                .await
                .unwrap_or_else(|e| panic!("{key}: {e}"));
            assert!(broker.seen().is_empty(), "no question");
            let hop = &conn.hops()[0];
            assert_eq!(hop.host_key_status, HostKeyStatus::Certified);
            assert_eq!(
                hop.host_certificate.as_ref().unwrap().summary.key_id,
                "live host"
            );
            assert_eq!(
                hop.user_certificate.as_ref().unwrap().summary.key_id,
                "live user"
            );
        }
    }

    #[tokio::test]
    async fn live_user_certificates_the_server_refuses_are_explained() {
        let Some(s) = Sshd::start(GOOD_HOST) else {
            return;
        };
        let me = s.user.clone();
        for (ca, who, validity, want) in [
            (
                "ca_user",
                me.as_str(),
                "-2d:-1d",
                "By this computer's clock it expired on",
            ),
            ("ca_user", me.as_str(), "+1d:+2d", "it is valid only from"),
            (
                "ca_user",
                "somebody-else",
                "-1h:+1h",
                "It is for somebody-else and you sign in as",
            ),
            (
                "ca_other",
                me.as_str(),
                "-1h:+1h",
                "may not trust the authority",
            ),
        ] {
            s.sign(ca, "id_ed", who, validity);
            let e = connect(s.config("id_ed", ""), ScriptBroker::new(vec![]))
                .await
                .unwrap_err();
            assert!(matches!(e, Error::AuthFailed { .. }), "{e}");
            assert!(e.to_string().contains(want), "{want}: {e}");
        }
    }

    #[tokio::test]
    async fn live_host_certificates_that_fail_are_never_trusted_silently() {
        for (host, want) in [
            (&["-n", HOST, "-V", "-2d:-1d"][..], "it expired on"),
            (
                &["-n", "web2.example", "-V", "-1h:+1h"][..],
                "it is for web2.example",
            ),
            (&["-V", "-1h:+1h"][..], "it names no host"),
        ] {
            let Some(s) = Sshd::start(host) else { return };
            s.sign("ca_user", "id_ed", &s.user, "-1h:+1h");
            let broker = ScriptBroker::new(vec![]);
            let e = connect(s.config("id_ed", ""), broker.clone())
                .await
                .unwrap_err();
            assert!(matches!(e, Error::Cancelled { .. }), "{e}");
            let PromptKind::HostKey {
                authority: Some(gap),
                ..
            } = &broker.seen()[0].kind
            else {
                panic!()
            };
            assert!(gap.problem.to_string().contains(want), "{}", gap.problem);
            assert!(!gap.may_save());
        }
    }

    #[tokio::test]
    async fn live_a_revoked_authority_is_refused() {
        let Some(s) = Sshd::start(GOOD_HOST) else {
            return;
        };
        s.sign("ca_user", "id_ed", &s.user, "-1h:+1h");
        let ca = std::fs::read_to_string(s.dir.path().join("ca_host.pub")).unwrap();
        let c = s.config("id_ed", &format!("@revoked * {ca}"));
        let e = connect(c, ScriptBroker::new(vec![])).await.unwrap_err();
        assert!(matches!(e, Error::HostKeyRevoked { .. }), "{e}");
    }
}
