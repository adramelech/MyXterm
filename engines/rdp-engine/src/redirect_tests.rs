//! The handover's second connection against a fake server on loopback: what the helper sends (routing token,
//! RDSTLS request, RDSTLS credentials) and what it refuses (another protocol, another certificate, a refused
//! sign-in). The fake server speaks just enough: X.224 confirm, TLS, RDSTLS; then it reads what follows and hangs
//! up, so the connection sequence after RDSTLS ends with a network error.

use super::*;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use zeroize::Zeroizing;

struct Cert {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

fn cert(name: &str) -> Cert {
    cert_with(name, rcgen::KeyPair::generate().unwrap())
}

fn cert_with(name: &str, key: rcgen::KeyPair) -> Cert {
    let c = rcgen::CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    Cert {
        der: c.der().clone(),
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    }
}

fn read_tpkt(s: &mut impl Read) -> Vec<u8> {
    let mut head = [0u8; 4];
    s.read_exact(&mut head).unwrap();
    let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
    let mut rest = vec![0u8; len - 4];
    s.read_exact(&mut rest).unwrap();
    [head.to_vec(), rest].concat()
}

fn confirm(protocol: u32) -> Vec<u8> {
    let mut v = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
    // RDP_NEG_RSP with EXTENDED_CLIENT_DATA_SUPPORTED, as GNOME's server sends it.
    v.extend_from_slice(&[0x02, 0x01, 0x08, 0x00]);
    v.extend_from_slice(&protocol.to_le_bytes());
    v
}

/// What the fake server saw.
#[derive(Debug, Default)]
struct Seen {
    connection_request: Vec<u8>,
    tls: bool,
    auth_request: Vec<u8>,
    after_rdstls: Vec<u8>,
}

#[derive(Clone, Copy)]
enum Server {
    /// Selects RDSTLS, TLS, RDSTLS with this result code.
    Rdstls(u32),
    /// RDSTLS with the one cipher suite that Windows Server 2012 R2 has in common with us (BUG-323).
    OldCipher,
    /// Selects SSL instead.
    Ssl,
}

fn fake(server_cert: Cert, mode: Server) -> (u16, std::thread::JoinHandle<Seen>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let mut seen = Seen::default();
        let (mut s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        seen.connection_request = read_tpkt(&mut s);
        let result = match mode {
            Server::Ssl => {
                s.write_all(&confirm(negotiation::PROTOCOL_SSL)).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                return seen;
            }
            Server::Rdstls(r) => r,
            Server::OldCipher => 0,
        };
        s.write_all(&confirm(negotiation::PROTOCOL_RDSTLS)).unwrap();
        let mut provider = myxterm_tls_old_windows::provider();
        if matches!(mode, Server::OldCipher) {
            provider
                .cipher_suites
                .retain(|s| myxterm_tls_old_windows::is_old(Some(*s)));
        }
        let cfg = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![server_cert.der.clone()], server_cert.key.clone_key())
            .unwrap();
        let mut conn = rustls::ServerConnection::new(Arc::new(cfg)).unwrap();
        let mut tls = rustls::Stream::new(&mut conn, &mut s);
        // RDSTLS capabilities (2.2.17.1); writing drives the handshake.
        if tls.write_all(&[1, 0, 1, 0, 1, 0, 1, 0]).is_err() || tls.flush().is_err() {
            return seen;
        }
        seen.tls = true;
        let mut buf = vec![0u8; 4096];
        let n = tls.read(&mut buf).unwrap_or(0);
        seen.auth_request = buf[..n].to_vec();
        if n == 0 {
            return seen;
        }
        let mut rsp = vec![1, 0, 4, 0, 1, 0];
        rsp.extend_from_slice(&result.to_le_bytes());
        let _ = tls.write_all(&rsp);
        let _ = tls.flush();
        if result == 0 {
            let n = tls.read(&mut buf).unwrap_or(0);
            seen.after_rdstls = buf[..n].to_vec();
        }
        seen
    });
    (port, h)
}

fn handover_for(target: &[u8]) -> redirect::Handover {
    redirect::Handover {
        session_id: 9,
        routing_token: "Cookie: msts=4242".into(),
        username: Zeroizing::new("someone".into()),
        guid: Zeroizing::new(vec![0x47, 0x00, 0x55, 0x00]),
        password: Zeroizing::new(vec![0x6F, 0x00, 0x74, 0x00, 0x70, 0x00]),
        certificate_sha256: myxterm_tlstrust::sha256_fingerprint(target),
    }
}

fn leg(port: u16) -> Leg {
    Leg {
        peer: Peer::Direct(std::net::SocketAddr::from(([127, 0, 0, 1], port))),
        server_name: "server.example.test".into(),
        legacy_graphics: false,
        nla: true,
        handovers: 0,
        clipboard: myxterm_rdp::proto::ClipboardMode::Text,
        clip: Default::default(),
        devices: Default::default(),
        idle: None,
    }
}

fn config() -> ironrdp_connector::Config {
    connector_config(&ConnectRequest {
        address_host: "127.0.0.1".into(),
        address_port: 1,
        server_name: "server.example.test".into(),
        width: 1024,
        height: 768,
        scale: 100,
        policy: NlaPolicy::Prefer,
        pin: None,
        username: "first-leg-user".into(),
        domain: String::new(),
        legacy_graphics: false,
        clipboard: myxterm_rdp::proto::ClipboardMode::Text,
        folders: Vec::new(),
        sound: myxterm_rdp::proto::SoundMode::Off,
        gateway: None,
    })
    .unwrap()
}

fn run(port: u16, h: &redirect::Handover) -> Result<(), Fail> {
    run_with(&mut Out::nowhere(), port, h)
}

fn run_with(out: &mut Out, port: u16, h: &redirect::Handover) -> Result<(), Fail> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(follow_handover(out, None, &leg(port), &config(), h))
        .map(drop)
}

/// BUG-323: a server that has only the old cipher is reached, and the app hears of it. With any other the app doesn't.
#[test]
fn an_old_cipher_is_used_and_told() {
    struct Kept(Arc<std::sync::Mutex<Vec<u8>>>);
    impl Write for Kept {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    for (mode, told) in [
        (Server::OldCipher, Event::OldCipher.encode().to_vec()),
        (Server::Rdstls(0), Vec::new()),
    ] {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_RSA_SHA256).unwrap();
        let target = cert_with("server.example.test", key);
        let h = handover_for(&target.der);
        let (port, server) = fake(target, mode);
        let kept = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut out = Out {
            w: BufWriter::new(Box::new(Kept(kept.clone()))),
        };
        let result = run_with(&mut out, port, &h);
        out.flush().unwrap();
        assert!(
            !server.join().unwrap().after_rdstls.is_empty(),
            "connection result: {result:?}"
        );
        assert_eq!(*kept.lock().unwrap(), told);
    }
}

#[test]
fn the_handover_asks_for_rdstls_with_the_routing_token_and_sends_the_one_time_credentials() {
    let target = cert("server.example.test");
    let der = target.der.to_vec();
    let (port, server) = fake(target, Server::Rdstls(0));
    let h = handover_for(&der);
    let r = run(port, &h);
    let seen = server.join().unwrap();
    // X.224: the routing token verbatim with CRLF, and requestedProtocols = RDSTLS | SSL.
    let cr = &seen.connection_request;
    assert!(
        cr.windows(19).any(|w| w == b"Cookie: msts=4242\r\n"),
        "{cr:?}"
    );
    assert!(!cr.windows(8).any(|w| w == b"mstshash"), "no user cookie");
    let n = cr.len();
    assert_eq!(
        u32::from_le_bytes(cr[n - 4..].try_into().unwrap()),
        negotiation::PROTOCOL_RDSTLS | negotiation::PROTOCOL_SSL
    );
    // RDSTLS Authentication Request with the GUID and password blob as received.
    assert!(seen.tls);
    assert_eq!(
        seen.auth_request,
        redirect::auth_request(&h).unwrap().to_vec()
    );
    // After RDSTLS the connection sequence went on over TLS (MCS Connect Initial)...
    assert!(!seen.after_rdstls.is_empty(), "{seen:?}; result: {r:?}");
    // The server supports extended client data, so the GCC blocks ask for the MCS message channel
    // (CS_MCS_MSGCHANNEL 0xC006), on which connect-time auto-detection then runs.
    assert!(
        seen.after_rdstls.windows(2).any(|w| w == [0x06, 0xC0]),
        "no message channel requested"
    );
    // ...and with the fake server gone it ends as a redirection-phase failure, not a panic.
    let (_, phase, _) = r.unwrap_err();
    assert_eq!(phase, FailPhase::Redirection);
}

#[test]
fn another_certificate_than_the_named_one_is_a_hard_stop_before_rdstls() {
    let presented = cert("server.example.test");
    let named = cert("server.example.test");
    let (port, server) = fake(presented, Server::Rdstls(0));
    let r = run(port, &handover_for(&named.der));
    let seen = server.join().unwrap();
    assert!(
        seen.auth_request.is_empty(),
        "no credentials sent: {seen:?}"
    );
    let (kind, phase, text) = r.unwrap_err();
    assert_eq!((kind, phase), (FailKind::Tls, FailPhase::Redirection));
    assert!(text.contains("another certificate"), "{text}");
}

#[test]
fn a_server_that_picks_tls_instead_of_rdstls_gets_nothing() {
    let target = cert("server.example.test");
    let der = target.der.to_vec();
    let (port, server) = fake(target, Server::Ssl);
    let r = run(port, &handover_for(&der));
    let _ = server.join().unwrap();
    let (kind, phase, text) = r.unwrap_err();
    assert_eq!(
        (kind, phase),
        (FailKind::RedirectRefused, FailPhase::Redirection)
    );
    assert!(text.contains("PROTOCOL_SSL"), "{text}");
}

#[test]
fn a_refused_rdstls_sign_in_is_an_authentication_failure_of_the_redirection() {
    let target = cert("server.example.test");
    let der = target.der.to_vec();
    let (port, server) = fake(target, Server::Rdstls(0x052e));
    let r = run(port, &handover_for(&der));
    let seen = server.join().unwrap();
    assert!(seen.after_rdstls.is_empty());
    let (kind, phase, text) = r.unwrap_err();
    assert_eq!(
        (kind, phase),
        (FailKind::Authentication, FailPhase::Redirection)
    );
    assert!(text.contains("logon failure"), "{text}");
}
