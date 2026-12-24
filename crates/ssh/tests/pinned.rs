//! Pinned mode (AI-agent connections, MCP-001, review R2-M4): the pin decides, known_hosts can only refuse, no host-key
//! prompt is reachable and nothing is written.

mod support;

use myxterm_ssh::{
    AgentConnectSpec, AgentSource, ConnectConfig, Error, HopConfig, HostKeyPin, HostKeyStatus,
    KnownHosts, connect,
};
use russh::MethodKind;
use std::path::{Path, PathBuf};
use support::*;

const USER: &str = "tester";

fn server() -> TestServer {
    TestServer::start(
        7,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw1".into()),
            ..Default::default()
        },
    )
}

fn pinned(server: &TestServer, kh: &Path, pin: HostKeyPin) -> ConnectConfig {
    ConnectConfig::for_agent(AgentConnectSpec {
        target: HopConfig::new("127.0.0.1", server.port(), USER),
        jumps: Vec::new(),
        known_hosts: vec![kh.to_path_buf()],
        agent: AgentSource::Disabled,
        proxy: None,
        pinned_host_keys: vec![pin],
    })
}

fn tmp() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    let kh = d.path().join("known_hosts");
    (d, kh)
}

#[tokio::test]
async fn a_matching_pin_connects_without_any_host_key_prompt_and_writes_nothing() {
    let server = server();
    let (_d, kh) = tmp();
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let conn = connect(
        pinned(&server, &kh, HostKeyPin::new(server.host_key.clone())),
        broker.clone(),
    )
    .await
    .unwrap();
    let seen = broker.seen();
    assert!(
        !seen.iter().any(is_host_key_prompt),
        "no host-key prompt in pinned mode"
    );
    assert_eq!(seen.len(), 1);
    // The pinned key counts as verified for the stored-secret rule (review R2-M4) and is reported as Pinned, not Known.
    assert_eq!(seen[0].host_key_status, Some(HostKeyStatus::Pinned));
    assert!(seen[0].may_release_stored_secret());
    assert_eq!(conn.hops()[0].host_key_status, HostKeyStatus::Pinned);
    assert_eq!(conn.new_host_keys().count(), 0);
    assert!(!kh.exists(), "nothing written to known_hosts");
}

#[tokio::test]
async fn a_different_key_is_refused_before_any_prompt_or_auth() {
    let server = server();
    let (_d, kh) = tmp();
    // Even when known_hosts trusts the presented key, the pin decides.
    KnownHosts::add(&kh, "127.0.0.1", server.port(), &server.host_key, false).unwrap();
    let other = host_key_of(&ed25519(99));
    let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
    let err = connect(
        pinned(&server, &kh, HostKeyPin::new(other.clone())),
        broker.clone(),
    )
    .await
    .unwrap_err();
    match &err {
        Error::HostKeyPinMismatch { expected, got, hop } => {
            assert_eq!(expected, &other.fingerprint());
            assert_eq!(got, &server.host_key.fingerprint());
            assert!(hop.is_target());
        }
        e => panic!("expected HostKeyPinMismatch, got {e}"),
    }
    assert_eq!(err.category(), "host-key");
    assert!(broker.seen().is_empty());
    assert_eq!(server.count("auth:"), 0, "{:?}", server.events());
}

#[tokio::test]
async fn known_hosts_can_still_refuse_a_pinned_key() {
    let server = server();
    for line in [
        // Changed: known_hosts names another key for this host.
        format!(
            "[127.0.0.1]:{} {}",
            server.port(),
            host_key_of(&ed25519(98)).to_openssh()
        ),
        format!("@revoked * {}", server.host_key.to_openssh()),
    ] {
        let (_d, kh) = tmp();
        std::fs::write(&kh, format!("{line}\n")).unwrap();
        let broker = ScriptBroker::new(vec![accept_host(), password("pw1")]);
        let err = connect(
            pinned(&server, &kh, HostKeyPin::new(server.host_key.clone())),
            broker.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(
                err,
                Error::HostKeyChanged { .. } | Error::HostKeyRevoked { .. }
            ),
            "{line}: {err}"
        );
        // HOST_KEY_REPLACE_R1 M2: no key to replace anything with, so no way from a pinned connection to a replace.
        if let Error::HostKeyChanged { presented, .. } = &err {
            assert!(presented.is_none(), "{err}");
        }
        assert!(broker.seen().is_empty());
        assert_eq!(server.count("auth:"), 0);
    }
}

#[tokio::test]
async fn one_pin_per_hop_is_required() {
    let server = server();
    let (_d, kh) = tmp();
    let mut c = pinned(&server, &kh, HostKeyPin::new(server.host_key.clone()));
    c.pinned_host_keys = Some(Vec::new());
    let broker = ScriptBroker::new(vec![password("pw1")]);
    let err = connect(c, broker.clone()).await.unwrap_err();
    assert!(matches!(err, Error::Config(_)), "{err}");
    assert_eq!(server.count("auth:"), 0);
}
