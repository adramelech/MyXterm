//! The server's host key at a key re-exchange (GHSA-2g9f-8rqf-xc75): the connection stays with the key it was accepted
//! with. Another one ends it, with the reason in words, nobody is asked, and nothing is written.

mod support;

use myxterm_ssh::{
    AgentConnectSpec, AgentSource, ConnectConfig, Connection, HopConfig, HostKeyPin, HostKeyStatus,
    KnownHosts, Pty, TransportEnd, connect,
};
use russh::MethodKind;
use russh::keys::ssh_key::certificate::{Builder, CertType};
use russh::keys::ssh_key::{Certificate, PrivateKey};
use russh::server;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use support::*;

const HOST: &str = "127.0.0.1";
const HOST_CA: u8 = 50;

/// Gives a running server another host key. russh has no way to do that, and a client has to be told apart from one that
/// never looks.
fn change_host_key(config: &Arc<server::Config>, key: PrivateKey, certificates: Vec<Certificate>) {
    let config = Arc::as_ptr(config).cast_mut();
    // SAFETY: called from the handler of the server's only connection, in its session task, which holds no reference
    // into the config across a handler call (it passes `&mut Session`, the owner of its `Arc`). Nothing else reads the
    // config meanwhile: the accept loop only clones the `Arc`, and does so for a new connection.
    unsafe {
        (*config).keys = vec![key];
        (*config).certificates = certificates;
    }
}

fn server(certs: Vec<Certificate>, next: Vec<(PrivateKey, Vec<Certificate>)>) -> TestServer {
    TestServer::start(
        1,
        ServerOpts {
            methods: vec![MethodKind::Password],
            password: Some("pw1".into()),
            host_certificates: certs,
            next_host_keys: next,
            change_host_key: Some(change_host_key),
            ..Default::default()
        },
    )
}

struct Client {
    conn: Connection,
    broker: Arc<ScriptBroker>,
    kh: PathBuf,
    text: String,
    _dir: tempfile::TempDir,
}

async fn client(s: &TestServer, known: Option<&str>, pin: Option<HostKeyPin>) -> Client {
    let dir = tempfile::tempdir().unwrap();
    let kh = dir.path().join("known_hosts");
    match known {
        Some(text) => std::fs::write(&kh, text).unwrap(),
        None => {
            KnownHosts::add(&kh, HOST, s.port(), &s.host_key, false).unwrap();
        }
    }
    let text = std::fs::read_to_string(&kh).unwrap();
    let target = HopConfig::new(HOST, s.port(), "tester");
    let mut c = match pin {
        None => ConnectConfig::new(target, vec![kh.clone()]),
        Some(pin) => ConnectConfig::for_agent(AgentConnectSpec {
            target,
            jumps: Vec::new(),
            known_hosts: vec![kh.clone()],
            agent: AgentSource::Disabled,
            proxy: None,
            pinned_host_keys: vec![pin],
        }),
    };
    c.agent = AgentSource::Disabled;
    c.timeout = Duration::from_secs(5);
    let broker = ScriptBroker::new(vec![password("pw1")]);
    let conn = connect(c, broker.clone()).await.unwrap();
    Client {
        conn,
        broker,
        kh,
        text,
        _dir: dir,
    }
}

impl Client {
    /// The server takes its next host key, then a key exchange is asked for. Everything sent after that waits for it.
    async fn rekey_with_the_next_key(&self) {
        let mut e = self.conn.exec_command("next host key").await.unwrap();
        while e.recv().await.is_some() {}
        self.conn.test_rekey().await.unwrap();
    }

    async fn works(&self) {
        let mut sh = self
            .conn
            .open_shell(Pty::new("xterm", 80, 24))
            .await
            .unwrap();
        sh.write(b"still here\n").await.unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(5), sh.recv()).await;
        assert!(ev.unwrap().is_some());
    }

    /// The connection ended over `new`, said so in words, and asked and wrote nothing.
    async fn ended_over(&self, new: &PrivateKey, old: &PrivateKey) {
        let why = tokio::time::timeout(Duration::from_secs(5), self.conn.closed())
            .await
            .expect("the connection went on with another host key");
        assert!(why.contains("another host key"), "{why}");
        let (new, old) = (
            host_key_of(new).fingerprint(),
            host_key_of(old).fingerprint(),
        );
        assert!(
            why.contains(&format!("({new}, before it was {old})")),
            "{why}"
        );
        // Not a lost link: nothing reconnects by itself.
        assert_eq!(self.conn.transport_end(), Some(TransportEnd::Other));
        assert!(self.conn.exec_command("anything").await.is_err());
        assert_eq!(self.broker.kinds().len(), 1, "only the password was asked");
        assert_eq!(std::fs::read_to_string(&self.kh).unwrap(), self.text);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn another_host_key_at_a_rekey_ends_the_connection_in_words() {
    let other = ed25519(9);
    let s = server(vec![], vec![(ed25519(1), vec![]), (other.clone(), vec![])]);
    let c = client(&s, None, None).await;
    c.rekey_with_the_next_key().await; // the same key again
    c.works().await;
    let mut shell = c.conn.open_shell(Pty::new("xterm", 80, 24)).await.unwrap();
    c.rekey_with_the_next_key().await;
    c.ended_over(&other, &ed25519(1)).await;
    assert_eq!(shell.recv().await, None, "the open shell ends too");
    assert_eq!(s.count("exec:anything"), 0);
}

/// Also where the new key is one the user has recorded for this very host: which key may change to which is a question
/// for a new connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recorded_key_does_not_replace_the_one_in_use() {
    let other = ed25519(9);
    let s = server(vec![], vec![(other.clone(), vec![])]);
    let text: String = [&ed25519(1), &other]
        .map(|k| format!("[{HOST}]:{} {}\n", s.port(), host_key_of(k).to_openssh()))
        .concat();
    let c = client(&s, Some(&text), None).await;
    assert_eq!(c.conn.hops()[0].host_key_status, HostKeyStatus::Known);
    c.rekey_with_the_next_key().await;
    c.ended_over(&other, &ed25519(1)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_connection_keeps_its_key() {
    let other = ed25519(9);
    let s = server(vec![], vec![(ed25519(1), vec![]), (other.clone(), vec![])]);
    let pin = HostKeyPin::new(s.host_key.clone());
    let c = client(&s, None, Some(pin)).await;
    assert_eq!(c.conn.hops()[0].host_key_status, HostKeyStatus::Pinned);
    c.rekey_with_the_next_key().await;
    c.works().await;
    c.rekey_with_the_next_key().await;
    c.ended_over(&other, &ed25519(1)).await;
}

fn host_cert(of: &PrivateKey, serial: u64) -> Certificate {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let key = of.public_key().key_data().clone();
    let mut b = Builder::new(vec![3; 16], key, now - 3600, now + 3600).unwrap();
    b.serial(serial).unwrap();
    b.cert_type(CertType::Host).unwrap();
    b.key_id("test cert").unwrap();
    b.valid_principal(HOST).unwrap();
    b.sign(&ed25519(HOST_CA)).unwrap()
}

/// A certified host: a renewed certificate for the same key is the same host; another key is not, whatever certifies it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_certified_host_may_renew_its_certificate_but_not_change_its_key() {
    let (key, other) = (ed25519(1), ed25519(9));
    let s = server(
        vec![host_cert(&key, 1)],
        vec![
            (key.clone(), vec![host_cert(&key, 2)]),
            (other.clone(), vec![host_cert(&other, 3)]),
        ],
    );
    let ca = host_key_of(&ed25519(HOST_CA)).to_openssh();
    let c = client(&s, Some(&format!("@cert-authority * {ca}\n")), None).await;
    assert_eq!(c.conn.hops()[0].host_key_status, HostKeyStatus::Certified);
    c.rekey_with_the_next_key().await;
    c.works().await;
    c.rekey_with_the_next_key().await;
    c.ended_over(&other, &key).await;
}
