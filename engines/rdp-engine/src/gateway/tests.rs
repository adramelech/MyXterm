//! A gateway in this process: real TLS, real NTLM (sspi's server side), and MS-TSGU packets written out byte by byte from
//! the published layouts (section 2.2.10), never with the client's own encoder. It is still written by the same reading of
//! the document as the client: only a real gateway can show that the reading is right.

use super::http::Scheme;
use super::*;
use crate::{Leg, Peer, follow_handover, redirect};
use myxterm_rdp::proto::{ClipboardMode, NlaPolicy, SoundMode};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sspi::{SecurityStatus, ServerRequestFlags};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Mutex;
use zeroize::Zeroizing;

const GATEWAY: &str = "gw.example.test";
const COMPUTER: &str = "pc.example.test";
const USER: &str = "gw-user";
const PASSWORD: &str = "for-the-gateway-only";
const COMPUTER_PASSWORD: &str = "for-the-computer-only";

// ---- the published bytes ----

const HANDSHAKE_REQUEST: &[u8] = &[1, 0, 0, 0, 14, 0, 0, 0, 1, 0, 0, 0, 0, 0];
const HANDSHAKE_OK: &[u8] = &[
    2, 0, 0, 0, 18, 0, 0, 0, // header
    0, 0, 0, 0, // errorCode
    1, 0, 0, 0, 0, 0, // version 1.0, serverVersion, ExtendedAuth
];
const TUNNEL_CREATE: &[u8] = &[4, 0, 0, 0, 16, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0];
const TUNNEL_OK: &[u8] = &[
    5, 0, 0, 0, 26, 0, 0, 0, // header
    1, 0, // serverVersion
    0, 0, 0, 0, // statusCode
    3, 0, // fieldsPresent: tunnel id, capabilities
    0, 0, // reserved
    10, 0, 0, 0, // tunnelId
    0x3F, 0, 0, 0, // capsFlags
];
const TUNNEL_AUTH: &[u8] = &[
    6, 0, 0, 0, 28, 0, 0, 0, // header
    0, 0, // fieldsPresent
    16, 0, // cbClientName
    b'm', 0, b'y', 0, b'x', 0, b't', 0, b'e', 0, b'r', 0, b'm', 0, 0, 0,
];
const AUTH_OK: &[u8] = &[
    7, 0, 0, 0, 16, 0, 0, 0, // header
    0, 0, 0, 0, // errorCode
    0, 0, 0, 0, // fieldsPresent, reserved
];
const CHANNEL_OK: &[u8] = &[
    9, 0, 0, 0, 20, 0, 0, 0, // header
    0, 0, 0, 0, // errorCode
    1, 0, 0, 0, // fieldsPresent: channel id; reserved
    1, 0, 0, 0, // channelId
];
const CLOSE_CHANNEL: &[u8] = &[0x10, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0];
const CLOSE_CHANNEL_OK: &[u8] = &[0x11, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0];
const KEEPALIVE: &[u8] = &[0xD, 0, 0, 0, 8, 0, 0, 0];

/// HTTP_CHANNEL_PACKET for `pc.example.test`, port 3390.
fn channel_create() -> Vec<u8> {
    let mut v = vec![8, 0, 0, 0, 48, 0, 0, 0, 1, 0, 0x3E, 0x0D, 3, 0, 32, 0];
    v.extend(COMPUTER.bytes().flat_map(|b| [b, 0]));
    v.extend([0, 0]);
    v
}

fn auth_ok(redirection: u32, idle: u32) -> Vec<u8> {
    let mut v = vec![7, 0, 0, 0, 24, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0];
    v.extend(redirection.to_le_bytes());
    v.extend(idle.to_le_bytes());
    v
}

/// A tunnel answer with a consent message (after the tunnel id, the capabilities).
fn tunnel_with_consent(text: &str) -> Vec<u8> {
    let text: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut v = TUNNEL_OK.to_vec();
    v[14] = 0x13;
    v.extend((text.len() as u16).to_le_bytes());
    v.extend(&text);
    let len = v.len() as u32;
    v[4..8].copy_from_slice(&len.to_le_bytes());
    v
}

fn data(bytes: &[u8]) -> Vec<u8> {
    let mut v = vec![0xA, 0, 0, 0];
    v.extend((10 + bytes.len() as u32).to_le_bytes());
    v.extend((bytes.len() as u16).to_le_bytes());
    v.extend(bytes);
    v
}

/// An answer that is only an error code: `kind` with its fixed part of `len` bytes, the code at `at`.
fn error(kind: u8, len: u8, at: usize, code: u32) -> Vec<u8> {
    let mut v = vec![0; usize::from(len)];
    v[0] = kind;
    v[4] = len;
    v[at..at + 4].copy_from_slice(&code.to_le_bytes());
    v
}

/// A server's frame (RFC 6455 5.2): FIN and binary, not masked.
fn frame(payload: &[u8]) -> Vec<u8> {
    raw_frame(0x82, payload)
}

fn raw_frame(first: u8, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![first];
    match payload.len() {
        n @ 0..126 => v.push(n as u8),
        n @ 126..65536 => {
            v.push(126);
            v.extend((n as u16).to_be_bytes());
        }
        n => {
            v.push(127);
            v.extend((n as u64).to_be_bytes());
        }
    }
    v.extend(payload);
    v
}

// ---- the gateway ----

struct Cert {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

fn cert(name: &str) -> Cert {
    let key = rcgen::KeyPair::generate().unwrap();
    let c = rcgen::CertificateParams::new(vec![name.to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    Cert {
        der: c.der().clone(),
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    }
}

fn server_tls(c: &Cert) -> rustls::ServerConnection {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![c.der.clone()], c.key.clone_key())
        .unwrap();
    rustls::ServerConnection::new(Arc::new(cfg)).unwrap()
}

/// One accepted connection to the gateway.
struct Srv {
    tls: rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    cert: CertificateDer<'static>,
    /// Payload of client frames not yet taken as packets.
    payload: Vec<u8>,
    /// Data to the computer not yet read by the "computer".
    inner: Vec<u8>,
    /// Every byte the client sent inside the TLS, for searches.
    seen: Vec<u8>,
}

impl Srv {
    fn accept(l: &TcpListener, c: &Cert) -> Srv {
        let (s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        Srv {
            tls: rustls::StreamOwned::new(server_tls(c), s),
            cert: c.der.clone(),
            payload: Vec::new(),
            inner: Vec::new(),
            seen: Vec::new(),
        }
    }

    fn take(&mut self, n: usize) -> Option<Vec<u8>> {
        let mut b = vec![0; n];
        self.tls.read_exact(&mut b).ok()?;
        self.seen.extend(&b);
        Some(b)
    }

    /// One HTTP request's head; `None` when the client is gone.
    fn request(&mut self) -> Option<String> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.extend(self.take(1)?);
        }
        Some(String::from_utf8(head).unwrap())
    }

    fn send(&mut self, bytes: &[u8]) {
        let _ = self.tls.write_all(bytes);
        let _ = self.tls.flush();
    }

    /// A 401 with a page, as IIS sends one.
    fn unauthorised(&mut self, schemes: &[&str]) {
        let mut r = "HTTP/1.1 401 Unauthorized\r\nServer: Microsoft-IIS/10.0\r\n".to_string();
        for s in schemes {
            r += &format!("WWW-Authenticate: {s}\r\n");
        }
        r += "Content-Length: 13\r\n\r\nUnauthorized.";
        self.send(r.as_bytes());
    }

    fn status(&mut self, line: &str) {
        self.send(format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\n\r\n").as_bytes());
    }

    /// The whole sign-in up to the open WebSocket. `false`: the user was refused (and told so).
    fn sign_in(&mut self) -> bool {
        self.request().unwrap();
        self.unauthorised(&["Negotiate", "NTLM"]);
        self.ntlm(None)
    }

    /// The NTLM part. `binding`: another certificate the client is expected to be bound to.
    fn ntlm(&mut self, binding: Option<&[u8]>) -> bool {
        let mut ntlm = Ntlm::new();
        let mut token = b"tls-server-end-point:".to_vec();
        token.extend(
            aws_lc_rs::digest::digest(
                &aws_lc_rs::digest::SHA256,
                binding.unwrap_or(&self.cert.clone()),
            )
            .as_ref(),
        );
        ntlm.set_channel_bindings(&token);
        let id = AuthIdentity {
            username: Username::new(USER, Some("EDGE")).unwrap(),
            password: PASSWORD.to_string().into(),
        };
        let hello = self.request().unwrap();
        let (_, challenge) = accept(&mut ntlm, &id, &authorization(&hello)).unwrap();
        self.unauthorised(&[&format!("NTLM {}", b64(&challenge))]);
        let Some(answer) = self.request() else {
            return false;
        };
        if accept(&mut ntlm, &id, &authorization(&answer)).is_err()
            || ntlm.complete_auth_token(&mut []).is_err()
        {
            self.unauthorised(&["Negotiate", "NTLM"]);
            return false;
        }
        self.upgrade(&answer);
        true
    }

    fn upgrade(&mut self, request: &str) {
        let accept = ws_accept(header(request, "Sec-WebSocket-Key"));
        self.send(
            format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            )
            .as_bytes(),
        );
    }

    /// One client frame: (first byte, payload), checked to be masked as RFC 6455 wants it.
    fn client_frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let h = self.take(2)?;
        assert_ne!(h[1] & 0x80, 0, "a client's frame is masked");
        let n = match h[1] & 0x7F {
            126 => {
                let b = self.take(2)?;
                usize::from(u16::from_be_bytes([b[0], b[1]]))
            }
            127 => panic!("no packet is that long"),
            n => usize::from(n),
        };
        let key = self.take(4)?;
        let body = self.take(n)?;
        Some((
            h[0],
            body.iter()
                .enumerate()
                .map(|(i, b)| b ^ key[i % 4])
                .collect(),
        ))
    }

    /// The client's next packet.
    fn packet(&mut self) -> Option<Vec<u8>> {
        loop {
            if self.payload.len() >= 8 {
                let n = u32::from_le_bytes(self.payload[4..8].try_into().unwrap()) as usize;
                if self.payload.len() >= n {
                    return Some(self.payload.drain(..n).collect());
                }
            }
            let (first, body) = self.client_frame()?;
            assert_eq!(first, 0x82, "whole binary messages");
            self.payload.extend(body);
        }
    }

    fn answer(&mut self, expected: &[u8], reply: &[u8]) {
        assert_eq!(self.packet().as_deref(), Some(expected));
        self.send(&frame(reply));
    }

    /// Everything from the sign-in to the open channel.
    fn open(&mut self) {
        assert!(self.sign_in());
        self.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
        self.answer(TUNNEL_CREATE, TUNNEL_OK);
        self.answer(TUNNEL_AUTH, AUTH_OK);
        self.answer(&channel_create(), CHANNEL_OK);
    }
}

/// The computer's side: reads and writes the data packets' contents.
impl Read for Srv {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.inner.is_empty() {
            let Some(p) = self.packet() else { return Ok(0) };
            assert_eq!(p[0], 0xA, "{p:?}");
            assert_eq!(p.len(), 10 + usize::from(u16::from_le_bytes([p[8], p[9]])));
            self.inner.extend(&p[10..]);
        }
        let n = buf.len().min(self.inner.len());
        buf[..n].copy_from_slice(&self.inner[..n]);
        self.inner.drain(..n);
        Ok(n)
    }
}

impl Write for Srv {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.send(&frame(&data(&buf[..buf.len().min(1000)])));
        Ok(buf.len().min(1000))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn header<'a>(request: &'a str, name: &str) -> &'a str {
    request
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}: ")))
        .unwrap_or_else(|| panic!("no {name} in {request}"))
}

fn authorization(request: &str) -> Vec<u8> {
    let token = header(request, "Authorization")
        .strip_prefix("NTLM ")
        .unwrap();
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(token)
        .unwrap()
}

fn b64(b: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn ws_accept(key: &str) -> String {
    b64(aws_lc_rs::digest::digest(
        &aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY,
        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
    )
    .as_ref())
}

/// One step of sspi's NTLM server.
fn accept(
    ntlm: &mut Ntlm,
    id: &AuthIdentity,
    token: &[u8],
) -> Result<(SecurityStatus, Vec<u8>), sspi::Error> {
    let mut cred = ntlm
        .acquire_credentials_handle()
        .with_credential_use(CredentialUse::Inbound)
        .with_auth_data(id)
        .execute(ntlm)?;
    let mut input = [SecurityBuffer::new(token.to_vec(), BufferType::Token)];
    let mut output = [SecurityBuffer::new(Vec::new(), BufferType::Token)];
    let builder = ntlm
        .accept_security_context()
        .with_credentials_handle(&mut cred.credentials_handle)
        .with_context_requirements(ServerRequestFlags::ALLOCATE_MEMORY)
        .with_target_data_representation(DataRepresentation::Native)
        .with_input(&mut input)
        .with_output(&mut output);
    let status = ntlm
        .accept_security_context_impl(builder)?
        .resolve_to_result()?
        .status;
    let [out] = output;
    Ok((status, out.buffer))
}

// ---- the app ----

/// The app's side of the pipe: notes every event and answers the questions.
struct App {
    events: Arc<Mutex<Vec<Event>>>,
    buffer: Vec<u8>,
    tx: mpsc::Sender<Command>,
    gateway_password: Option<&'static str>,
    accept: bool,
    /// Checks the order of the events, as the real app does.
    sequence: myxterm_rdp::Sequence,
}

impl Write for App {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buffer.extend(buf);
        while self.buffer.len() >= 4 {
            let n = u32::from_le_bytes(self.buffer[..4].try_into().unwrap()) as usize;
            if self.buffer.len() < 4 + n {
                break;
            }
            let e = Event::decode(self.buffer[4], &self.buffer[5..4 + n]).unwrap();
            self.buffer.drain(..4 + n);
            self.sequence.check(&e).unwrap();
            let answer = match e {
                Event::NeedGatewayPassword { nonce } => Some(match self.gateway_password {
                    Some(p) => Command::GatewayPassword {
                        nonce,
                        secret: SecretText(Zeroizing::new(p.into())),
                    },
                    None => Command::Disconnect,
                }),
                Event::GatewayConsent { nonce, .. } => Some(Command::GatewayConsent {
                    nonce,
                    accept: self.accept,
                }),
                Event::NeedPassword { nonce, .. } => Some(Command::Password {
                    nonce,
                    secret: SecretText(Zeroizing::new(COMPUTER_PASSWORD.into())),
                    blank: false,
                }),
                _ => None,
            };
            if let Some(a) = answer {
                self.tx.try_send(a).unwrap();
            }
            self.events.lock().unwrap().push(e);
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn request(port: u16, pin: Option<[u8; 32]>) -> ConnectRequest {
    ConnectRequest {
        address_host: "127.0.0.1".into(),
        address_port: port,
        server_name: COMPUTER.into(),
        width: 1024,
        height: 768,
        scale: 100,
        policy: NlaPolicy::Require,
        pin: None,
        username: "alice".into(),
        domain: String::new(),
        legacy_graphics: false,
        clipboard: ClipboardMode::Text,
        folders: vec!["Reports".into()],
        sound: SoundMode::Off,
        keyboard_layout: myxterm_rdp::layout::US,
        gateway: Some(GatewayRequest {
            host: GATEWAY.into(),
            port: 443,
            target_port: 3390,
            pin,
            username: USER.into(),
            domain: "EDGE".into(),
        }),
    }
}

struct Ran {
    events: Vec<Event>,
    /// What [`connect`] gave back.
    result: Result<Option<GatewayLimits>, Fail>,
}

impl Ran {
    #[track_caller]
    fn failed(&self, kind: FailKind, text: &str) {
        let (k, phase, m) = self.result.as_ref().unwrap_err();
        assert_eq!((*k, *phase), (kind, FailPhase::Gateway), "{m}");
        assert!(m.contains(text), "{m}");
    }
    fn asked(&self) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, Event::NeedGatewayPassword { .. }))
            .count()
    }
}

#[derive(Clone, Copy)]
struct With {
    password: Option<&'static str>,
    accept: bool,
    /// None: the gateway's own certificate is pinned.
    pin: Option<Option<[u8; 32]>>,
}

const NORMAL: With = With {
    password: Some(PASSWORD),
    accept: true,
    pin: None,
};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Runs `then` with the line a connection through `gateway` gave (on this thread); the gateway runs on its own.
fn with_line<T: Send + 'static, R>(
    how: With,
    gateway: impl FnOnce(TcpListener, Cert) -> T + Send + 'static,
    then: impl AsyncFnOnce(Line) -> R,
) -> (Ran, T, Option<R>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let c = cert(GATEWAY);
    let own = myxterm_tlstrust::sha256_fingerprint(&c.der);
    let req = request(port, how.pin.unwrap_or(Some(own)));
    let server = std::thread::spawn(move || gateway(l, c));
    let events = Arc::new(Mutex::new(Vec::new()));
    let (tx, mut rx) = mpsc::channel(16);
    let mut out = Out {
        w: std::io::BufWriter::new(Box::new(App {
            events: events.clone(),
            buffer: Vec::new(),
            tx,
            gateway_password: how.password,
            accept: how.accept,
            sequence: myxterm_rdp::Sequence::new(req.policy, None)
                .with_gateway(req.gateway.as_ref())
                .with_folders(true),
        })),
    };
    let (result, value) = runtime().block_on(async {
        let tcp = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let g = req.gateway.as_ref().unwrap();
        match connect(&req, g, tcp, &mut rx, &mut out).await {
            Ok(Some((line, limits))) => (Ok(Some(limits)), Some(then(line).await)),
            Ok(None) => (Ok(None), None),
            Err(f) => (Err(f), None),
        }
    });
    let seen = server.join().unwrap();
    let events = std::mem::take(&mut *events.lock().unwrap());
    (Ran { events, result }, seen, value)
}

fn run<T: Send + 'static>(
    how: With,
    gateway: impl FnOnce(TcpListener, Cert) -> T + Send + 'static,
) -> (Ran, T) {
    let (ran, seen, _) = with_line(how, gateway, async |_| ());
    (ran, seen)
}

// ---- tests ----

/// The requests as MS-TSGU, RFC 6455 and RFC 7230 have them, the packets byte by byte, and data both ways.
#[test]
fn a_connection_through_the_gateway() {
    use tokio::io::AsyncReadExt as _;
    let gateway = |l: TcpListener, c: Cert| {
        let mut s = Srv::accept(&l, &c);
        let first = s.request().unwrap();
        s.unauthorised(&["Negotiate", "NTLM"]);
        assert!(s.ntlm(None));
        s.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
        s.answer(TUNNEL_CREATE, TUNNEL_OK);
        s.answer(TUNNEL_AUTH, &auth_ok(0x8000_0000, 0));
        s.answer(&channel_create(), CHANNEL_OK);
        assert_eq!(s.packet().unwrap(), data(b"to the computer"));
        // Two packets in one frame, one packet in two frames of one message, a keep-alive and a ping between them.
        let mut both = data(b"one ");
        both.extend(data(b"two "));
        s.send(&frame(&both));
        s.send(&frame(KEEPALIVE));
        let three = data(b"three");
        s.send(&raw_frame(0x02, &three[..3]));
        s.send(&raw_frame(0x89, b"are you there"));
        s.send(&raw_frame(0x80, &three[3..]));
        // The keep-alive gets a keep-alive, the ping its own bytes.
        let mut answers = [s.client_frame().unwrap(), s.client_frame().unwrap()];
        answers.sort();
        assert_eq!(
            answers,
            [
                (0x82, KEEPALIVE.to_vec()),
                (0x8A, b"are you there".to_vec())
            ]
        );
        // The computer ends its connection.
        s.send(&frame(&[0x10, 0, 0, 0, 12, 0, 0, 0, 0xA0, 0, 0, 0]));
        assert_eq!(
            s.packet().unwrap(),
            [0x11, 0, 0, 0, 12, 0, 0, 0, 0xA0, 0, 0, 0]
        );
        (first, s.seen)
    };
    let (ran, (first, seen), got) = with_line(NORMAL, gateway, async |mut line| {
        line.write_all(b"to the computer").await.unwrap();
        line.flush().await.unwrap();
        let mut got = Vec::new();
        line.read_to_end(&mut got).await.unwrap();
        assert_eq!(line.gateway_end(), None, "an ordinary end");
        got
    });
    assert_eq!(ran.result, Ok(Some(GatewayLimits::default())));
    assert_eq!(got.unwrap(), b"one two three");

    assert!(first.starts_with("RDG_OUT_DATA /remoteDesktopGateway/ HTTP/1.1\r\n"));
    assert_eq!(header(&first, "Host"), GATEWAY, "443 is not named");
    assert_eq!(header(&first, "Connection"), "Upgrade");
    assert_eq!(header(&first, "Upgrade"), "websocket");
    assert_eq!(header(&first, "Sec-WebSocket-Version"), "13");
    assert_eq!(header(&first, "Sec-WebSocket-Key").len(), 24);
    let id = header(&first, "RDG-Connection-Id");
    assert!(id.starts_with('{') && id.len() == 38 && id.as_bytes()[15] == b'4');
    assert!(!first.contains("Authorization"), "asked before signing in");
    let text = String::from_utf8_lossy(&seen);
    assert!(!text.contains(PASSWORD) && !text.contains("Basic"));
    assert!(matches!(
        ran.events[..],
        [
            Event::Stage(Stage::Gateway),
            Event::NeedGatewayPassword { .. },
            Event::GatewayLimits(_)
        ]
    ));
}

/// Reviewer's point 1: an unknown certificate is a question, a changed one a hard stop; the gateway gets no byte of HTTP.
#[test]
fn a_gateway_with_another_certificate_gets_nothing() {
    for pin in [None, Some([7; 32])] {
        let how = With {
            pin: Some(pin),
            ..NORMAL
        };
        let (ran, seen) = run(how, |l, c| {
            let mut s = Srv::accept(&l, &c);
            let _ = s.request();
            s.seen
        });
        assert_eq!(ran.result, Ok(None));
        assert_eq!(ran.asked(), 0);
        assert!(seen.is_empty());
        match (pin, ran.events.last().unwrap()) {
            (None, Event::GatewayCertUntrusted(_)) => {}
            (Some(p), Event::GatewayCertChanged { pinned, .. }) => assert_eq!(*pinned, p),
            (_, e) => panic!("{e:?}"),
        }
    }
}

/// No password is asked for when it would be of no use.
#[test]
fn a_gateway_without_ntlm_is_named_before_a_password_is_asked_for() {
    type Answer = fn(&mut Srv);
    let cases: [(Answer, FailKind, &str); 9] = [
        (
            |s| s.unauthorised(&["Kerberos"]),
            FailKind::GatewayUnsupported,
            "only these sign-ins: Kerberos",
        ),
        (
            |s| s.unauthorised(&["Basic realm=\"gw\"", "Bearer"]),
            FailKind::GatewayUnsupported,
            "only these sign-ins: Basic, Bearer",
        ),
        (
            |s| s.unauthorised(&[]),
            FailKind::GatewayUnsupported,
            "names no way",
        ),
        (
            |s| s.status("302 Found\r\nLocation: https://login.example.test/"),
            FailKind::GatewayUnsupported,
            "isn't followed (HTTP 302)",
        ),
        (
            |s| s.status("404 Not Found"),
            FailKind::GatewayUnsupported,
            "(HTTP 404)",
        ),
        (
            |s| s.status("200 OK"),
            FailKind::GatewayUnsupported,
            "without WebSocket",
        ),
        (
            |s| s.status("503 Service Unavailable"),
            FailKind::GatewayEnded,
            "(HTTP 503)",
        ),
        (
            |s| s.status("403 Forbidden"),
            FailKind::GatewayDenied,
            "403",
        ),
        (
            |s| s.send(b"SSH-2.0-OpenSSH_9.9\r\n\r\n\r\n"),
            FailKind::Protocol,
            "isn't HTTP",
        ),
    ];
    for (answer, kind, text) in cases {
        let (ran, seen) = run(NORMAL, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            s.request().unwrap();
            answer(&mut s);
            s.request()
        });
        ran.failed(kind, text);
        assert_eq!(ran.asked(), 0, "{text}");
        assert_eq!(seen, None, "nothing more was sent");
    }
    // A WebSocket for a request nobody signed in with.
    let (ran, _) = run(NORMAL, |l, c| {
        let mut s = Srv::accept(&l, &c);
        let r = s.request().unwrap();
        s.upgrade(&r);
        assert_eq!(s.client_frame(), None);
    });
    ran.failed(FailKind::GatewayUnsupported, "another way than HTTP");
}

/// A Kerberos-only gateway that offers "Negotiate": known only after the first NTLM token, still before the password is used.
#[test]
fn a_gateway_that_answers_no_challenge_gets_no_second_token() {
    let (ran, last) = run(NORMAL, |l, c| {
        let mut s = Srv::accept(&l, &c);
        s.request().unwrap();
        s.unauthorised(&["Negotiate"]);
        let hello = s.request().unwrap();
        assert!(header(&hello, "Authorization").starts_with("Negotiate "));
        s.unauthorised(&["Negotiate"]);
        s.request()
    });
    ran.failed(FailKind::GatewayUnsupported, "no NTLM");
    assert_eq!(last, None);
}

/// A wrong password is refused once and not tried again.
#[test]
fn a_refused_password_is_not_sent_twice() {
    let how = With {
        password: Some("something else"),
        ..NORMAL
    };
    let (ran, last) = run(how, |l, c| {
        let mut s = Srv::accept(&l, &c);
        assert!(!s.sign_in());
        s.request()
    });
    ran.failed(FailKind::Authentication, "401");
    assert_eq!((ran.asked(), last), (1, None));
}

/// The NTLM answer belongs to the gateway's certificate: relayed to a server with another one it is worthless.
#[test]
fn the_sign_in_is_bound_to_the_gateways_certificate() {
    let (ran, signed_in) = run(NORMAL, |l, c| {
        let mut s = Srv::accept(&l, &c);
        s.request().unwrap();
        s.unauthorised(&["NTLM"]);
        s.ntlm(Some(&cert(GATEWAY).der))
    });
    ran.failed(FailKind::Authentication, "401");
    assert!(!signed_in);
}

/// Windows Server 2022 answers a sign-in with another channel binding by closing the connection. That isn't the password's
/// fault, and the card doesn't say so.
#[test]
fn a_sign_in_that_is_not_answered_is_no_wrong_password() {
    let (ran, _) = run(NORMAL, |l, c| {
        let mut s = Srv::accept(&l, &c);
        s.request().unwrap();
        s.unauthorised(&["NTLM"]);
        let mut ntlm = Ntlm::new();
        let id = AuthIdentity {
            username: Username::new(USER, None).unwrap(),
            password: PASSWORD.to_string().into(),
        };
        let hello = s.request().unwrap();
        let (_, challenge) = accept(&mut ntlm, &id, &authorization(&hello)).unwrap();
        s.unauthorised(&[&format!("NTLM {}", b64(&challenge))]);
        s.request().unwrap();
    });
    assert_eq!(ran.asked(), 1);
    ran.failed(FailKind::Protocol, "another certificate");
}

#[test]
fn cancelling_the_password_ends_quietly() {
    let how = With {
        password: None,
        ..NORMAL
    };
    let (ran, last) = run(how, |l, c| {
        let mut s = Srv::accept(&l, &c);
        s.request().unwrap();
        s.unauthorised(&["NTLM"]);
        s.request()
    });
    assert_eq!((ran.result, last), (Ok(None), None));
}

/// The gateway closed the idle connection while the user typed: once more, on a new connection, only with the same
/// certificate.
#[test]
fn a_connection_that_ended_while_the_user_typed_is_dialled_again_once() {
    let gateway = |same: bool| {
        move |l: TcpListener, c: Cert| {
            let mut s = Srv::accept(&l, &c);
            s.request().unwrap();
            s.unauthorised(&["NTLM"]);
            s.tls.conn.send_close_notify();
            let _ = s.tls.flush();
            drop(s);
            let other = cert(GATEWAY);
            let mut s = Srv::accept(&l, if same { &c } else { &other });
            if !same {
                let _ = s.request();
                assert!(s.seen.is_empty());
                return;
            }
            assert!(s.ntlm(None));
            s.answer(HANDSHAKE_REQUEST, &error(2, 18, 8, 0x8007_59E8));
        }
    };
    let (ran, ()) = run(NORMAL, gateway(true));
    ran.failed(FailKind::GatewayUnsupported, "0x800759e8");
    assert_eq!(ran.asked(), 1);
    let (ran, ()) = run(NORMAL, gateway(false));
    ran.failed(FailKind::Tls, "another certificate");
}

/// A server that takes only RFC 6455's method.
#[test]
fn get_is_tried_when_the_other_method_is_refused() {
    let (ran, methods) = run(NORMAL, |l, c| {
        let mut s = Srv::accept(&l, &c);
        let a = s.request().unwrap();
        s.status("405 Method Not Allowed");
        let b = s.request().unwrap();
        s.status("405 Method Not Allowed");
        assert_eq!(s.request(), None);
        [a, b].map(|r| r.split(' ').next().unwrap().to_string())
    });
    ran.failed(FailKind::GatewayUnsupported, "405");
    assert_eq!(methods, ["RDG_OUT_DATA", "GET"]);
}

/// The gateway goes away at every step: a plain failure of the gateway's phase, never a hang or a panic.
#[test]
fn a_gateway_that_closes_at_any_step() {
    for step in 0..7 {
        let (ran, _) = run(NORMAL, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            if step == 0 {
                return;
            }
            s.request().unwrap();
            if step == 1 {
                return;
            }
            s.unauthorised(&["NTLM"]);
            if step == 2 {
                s.request().unwrap();
                drop(s);
                // The second connection is closed too.
                Srv::accept(&l, &c).request();
                return;
            }
            assert!(s.ntlm(None));
            let script: [(&[u8], &[u8]); 3] = [
                (HANDSHAKE_REQUEST, HANDSHAKE_OK),
                (TUNNEL_CREATE, TUNNEL_OK),
                (TUNNEL_AUTH, AUTH_OK),
            ];
            for (want, reply) in &script[..step - 3] {
                s.answer(want, reply);
            }
            s.packet().unwrap();
        });
        let (kind, phase, text) = ran.result.unwrap_err();
        assert_eq!(phase, FailPhase::Gateway, "{step}");
        let expected = match step {
            2 => kind == FailKind::GatewayUnsupported && text.contains("NTLM"),
            // After the sign-in and the handshake the step says what the gateway probably refused.
            4 | 5 => kind == FailKind::GatewayEnded && text.contains("let this user in"),
            6 => kind == FailKind::GatewayEnded && text.contains("asked for this computer"),
            _ => matches!(kind, FailKind::Network | FailKind::Tls),
        };
        assert!(expected, "{step}: {kind:?} {text}");
    }
}

/// The error codes of MS-TSGU 2.2.6 at the step where they come.
#[test]
fn refusals_name_the_policy_that_made_them() {
    let cases: [(usize, Vec<u8>, FailKind, &str); 7] = [
        (
            1,
            error(5, 18, 10, 0x8007_59DB),
            FailKind::GatewayDenied,
            "connection policy",
        ),
        (
            1,
            error(5, 18, 10, 0x8007_59F8),
            FailKind::GatewayUnsupported,
            "cookie",
        ),
        (
            1,
            error(5, 18, 10, 0x8007_59E9),
            FailKind::GatewayUnsupported,
            "ability",
        ),
        (
            2,
            error(7, 16, 8, 0x8007_59ED),
            FailKind::GatewayUnsupported,
            "health",
        ),
        (
            3,
            error(9, 16, 8, 0x8007_59DA),
            FailKind::GatewayDenied,
            "resource policy",
        ),
        (
            3,
            error(9, 16, 8, 0x0000_59DD),
            FailKind::GatewayTarget,
            "can't connect to the computer (0x000059dd)",
        ),
        (
            3,
            error(9, 16, 8, 0x1234),
            FailKind::GatewayEnded,
            "0x00001234",
        ),
    ];
    for (step, reply, kind, text) in cases {
        let (ran, _) = run(NORMAL, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            assert!(s.sign_in());
            for ok in &[HANDSHAKE_OK, TUNNEL_OK, AUTH_OK][..step] {
                s.packet().unwrap();
                s.send(&frame(ok));
            }
            s.packet().unwrap();
            s.send(&frame(&reply));
            assert_eq!(s.client_frame(), None);
        });
        ran.failed(kind, text);
    }
}

#[test]
fn a_gateways_message_is_shown_and_has_to_be_accepted() {
    let long = "x".repeat(31_997);
    for (text, accept) in [
        ("Правила\r\n1. Be kind.\0", true),
        ("Правила\r\n1. Be kind.\0", false),
        (long.as_str(), true),
    ] {
        let reply = tunnel_with_consent(text);
        let how = With { accept, ..NORMAL };
        let (ran, next) = run(how, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            assert!(s.sign_in());
            s.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
            s.answer(TUNNEL_CREATE, &reply);
            let next = s.packet();
            if next.is_some() {
                s.send(&frame(AUTH_OK));
                s.answer(&channel_create(), CHANNEL_OK);
            }
            next
        });
        let shown = ran.events.iter().find_map(|e| match e {
            Event::GatewayConsent { text, .. } => Some(text.as_str()),
            _ => None,
        });
        assert_eq!(shown, Some(text.trim_end_matches('\0')));
        if accept {
            assert_eq!(next.as_deref(), Some(TUNNEL_AUTH));
            assert!(ran.result.unwrap().is_some());
        } else {
            assert_eq!(next, None, "declined: nothing more is sent");
            assert_eq!(ran.result, Ok(None));
        }
    }
}

/// The fields of a health check are skipped, in both published lengths, and the message behind them is still shown. A gateway
/// that insists says so in its next answer (see `refusals_name_the_policy_that_made_them`).
#[test]
fn a_health_check_is_skipped() {
    let answer = |nonce: usize, message: Option<&str>| {
        let mut v = TUNNEL_OK[8..].to_vec();
        v[6] = if message.is_some() { 0x17 } else { 0x7 };
        v.extend(vec![7; nonce]);
        // The certificate, as a text of 6 bytes.
        v.extend([6, 0, b'M', 0, b'I', 0, 0, 0]);
        if let Some(m) = message {
            v.extend((m.len() as u16 * 2).to_le_bytes());
            v.extend(m.encode_utf16().flat_map(u16::to_le_bytes));
        }
        v
    };
    for nonce in [16, 20] {
        let r = packet::tunnel_response(&answer(nonce, Some("Be kind."))).unwrap();
        assert_eq!((r.status, r.capabilities), (0, 0x3F));
        assert_eq!(r.consent.as_deref(), Some("Be kind."), "{nonce}");
        let r = packet::tunnel_response(&answer(nonce, None)).unwrap();
        assert_eq!(r.consent, None);
    }
    // Cut anywhere: refused as long as there is a message to be read, never a panic.
    let whole = answer(20, Some("Be kind."));
    for n in 0..whole.len() {
        let _ = packet::tunnel_response(&whole[..n]);
    }
    assert!(packet::tunnel_response(&whole[..30]).is_err());

    let mut packet = vec![5, 0, 0, 0, 0, 0, 0, 0];
    packet.extend(answer(20, None));
    packet[4] = packet.len() as u8;
    let (ran, _) = run(NORMAL, move |l, c| {
        let mut s = Srv::accept(&l, &c);
        assert!(s.sign_in());
        s.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
        s.answer(TUNNEL_CREATE, &packet);
        s.answer(TUNNEL_AUTH, AUTH_OK);
        s.answer(&channel_create(), CHANNEL_OK);
    });
    assert!(ran.result.unwrap().is_some());
}

/// An idle limit from a gateway that doesn't say it has any counts for nothing.
#[test]
fn an_idle_limit_needs_the_gateways_capability() {
    for (capabilities, want) in [(0x3D, 0), (0x02, 30)] {
        let (ran, _) = run(NORMAL, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            assert!(s.sign_in());
            s.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
            let mut tunnel = TUNNEL_OK.to_vec();
            tunnel[22] = capabilities;
            s.answer(TUNNEL_CREATE, &tunnel);
            s.answer(TUNNEL_AUTH, &auth_ok(0, 30));
            s.answer(&channel_create(), CHANNEL_OK);
        });
        assert_eq!(ran.result.unwrap().unwrap().idle_minutes, want);
    }
}

/// The limits reach the app; `connect` in main.rs takes the channels out (see the whole way below).
#[test]
fn the_gateways_limits_are_read() {
    let limits = |no_clipboard, no_folders, idle_minutes| GatewayLimits {
        no_clipboard,
        no_folders,
        idle_minutes,
    };
    for (flags, idle, want) in [
        (0x8000_0000, 0, limits(false, false, 0)),
        (0x4000_0000, 0, limits(true, true, 0)),
        (0x1, 30, limits(false, true, 30)),
        (0x8, 0, limits(true, false, 0)),
        // Printers, ports and other devices: MyXterm offers none.
        (0x16, 0, limits(false, false, 0)),
        // "Enable all" doesn't lift what is forbidden beside it.
        (0x8000_0009, u32::MAX, limits(true, true, u32::MAX)),
    ] {
        let (ran, _) = run(NORMAL, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            assert!(s.sign_in());
            s.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
            s.answer(TUNNEL_CREATE, TUNNEL_OK);
            s.answer(TUNNEL_AUTH, &auth_ok(flags, idle));
            s.answer(&channel_create(), CHANNEL_OK);
        });
        assert_eq!(ran.result, Ok(Some(want)), "{flags:#x}");
    }
}

/// Lengths that lie, at each of the four answers.
#[test]
fn hostile_and_cut_answers_are_refused() {
    let with_len = |p: &[u8], len: u32| {
        let mut v = p.to_vec();
        v[4..8].copy_from_slice(&len.to_le_bytes());
        v
    };
    let mut cases: Vec<(usize, Vec<u8>)> = Vec::new();
    for (step, ok) in [HANDSHAKE_OK, TUNNEL_OK, AUTH_OK, CHANNEL_OK]
        .into_iter()
        .enumerate()
    {
        // Shorter than a header, longer than any packet, without the fixed fields, another packet's type.
        cases.push((step, with_len(ok, 0)));
        cases.push((step, with_len(ok, 7)));
        cases.push((step, with_len(ok, 0xFFFF_FFFF)));
        cases.push((step, with_len(&ok[..8], 8)));
        cases.push((step, with_len(&ok[..15], 15)));
        cases.push((step, data(b"early")));
        let mut other = ok.to_vec();
        other[0] = if step == 0 { 5 } else { 2 };
        cases.push((step, other));
    }
    // Fields the packet says it has and hasn't.
    let mut consent = tunnel_with_consent("hello");
    consent[26] = 200;
    cases.push((1, consent));
    let mut odd = tunnel_with_consent("hello");
    odd[26] = 9;
    cases.push((1, odd));
    let mut fields = AUTH_OK.to_vec();
    fields[12] = 3;
    cases.push((2, fields));
    for (step, reply) in cases {
        let text = format!("{step}: {reply:?}");
        let (ran, _) = run(NORMAL, move |l, c| {
            let mut s = Srv::accept(&l, &c);
            assert!(s.sign_in());
            for ok in &[HANDSHAKE_OK, TUNNEL_OK, AUTH_OK][..step] {
                s.packet().unwrap();
                s.send(&frame(ok));
            }
            s.packet().unwrap();
            s.send(&frame(&reply));
            while s.client_frame().is_some() {}
        });
        let (kind, phase, m) = ran.result.expect_err(&text);
        assert_eq!(
            (kind, phase),
            (FailKind::Protocol, FailPhase::Gateway),
            "{text}: {m}"
        );
    }
}

// ---- the whole way, with the computer behind the gateway ----

fn read_tpkt(s: &mut impl Read) -> Vec<u8> {
    let mut head = [0u8; 4];
    s.read_exact(&mut head).unwrap();
    let len = usize::from(u16::from_be_bytes([head[2], head[3]]));
    let mut rest = vec![0u8; len - 4];
    s.read_exact(&mut rest).unwrap();
    rest
}

fn confirm(protocol: u32) -> Vec<u8> {
    let mut v = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
    v.extend_from_slice(&[0x02, 0x00, 0x08, 0x00]);
    v.extend_from_slice(&protocol.to_le_bytes());
    v
}

/// `connect` of the engine itself against a gateway with these limits and a computer that picks `protocol`: the result, the
/// events, the X.224 request, the first message inside the computer's TLS, and everything the gateway saw.
fn whole_way(protocol: u32, redirection: u32) -> (Fail, Vec<Event>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (c, pc) = (cert(GATEWAY), cert(COMPUTER));
    let mut req = request(port, Some(myxterm_tlstrust::sha256_fingerprint(&c.der)));
    req.pin = Some(myxterm_tlstrust::sha256_fingerprint(&pc.der));
    req.policy = NlaPolicy::Prefer;
    let server = std::thread::spawn(move || {
        let mut s = Srv::accept(&l, &c);
        assert!(s.sign_in());
        s.answer(HANDSHAKE_REQUEST, HANDSHAKE_OK);
        s.answer(TUNNEL_CREATE, TUNNEL_OK);
        s.answer(TUNNEL_AUTH, &auth_ok(redirection, 0));
        s.answer(&channel_create(), CHANNEL_OK);
        let asked = read_tpkt(&mut s);
        s.write_all(&confirm(protocol)).unwrap();
        let mut conn = server_tls(&pc);
        let mut tls = rustls::Stream::new(&mut conn, &mut s);
        let mut first = [0; 4096];
        let n = tls.read(&mut first).unwrap();
        (asked, first[..n].to_vec(), s.seen)
    });
    let events = Arc::new(Mutex::new(Vec::new()));
    let (tx, mut rx) = mpsc::channel(16);
    let mut out = Out {
        w: std::io::BufWriter::new(Box::new(App {
            events: events.clone(),
            buffer: Vec::new(),
            tx,
            gateway_password: Some(PASSWORD),
            accept: true,
            sequence: myxterm_rdp::Sequence::new(req.policy, req.pin)
                .with_gateway(req.gateway.as_ref()),
        })),
    };
    let phase = std::cell::Cell::new(FailPhase::Connect);
    let devices = crate::Devices {
        sound: None,
        folders: Some(crate::folders::Shared::new(
            &req.folders,
            Default::default(),
        )),
    };
    let r = runtime().block_on(async {
        let reached = crate::reach(&req, &mut rx, &mut out, &phase).await?;
        let reached = reached.expect("the gateway lets the user through");
        crate::connect(&req, reached, &mut rx, &mut out, &phase, devices).await
    });
    let (asked, first, seen) = server.join().unwrap();
    let f = r
        .map(|_| ())
        .expect_err("the computer hung up after the first message");
    let events = std::mem::take(&mut *events.lock().unwrap());
    (f, events, asked, first, seen)
}

/// Gateway, X.224, the computer's own TLS and sign-in inside the channel. Two certificates, two passwords, and neither place
/// sees the other's.
#[test]
fn the_computers_tls_and_password_run_inside_the_gateway() {
    let (_, events, asked, first, seen) = whole_way(2, 0);
    // X.224 came through the channel, and then CredSSP's first message (a SEQUENCE) inside the computer's own TLS.
    assert_eq!(asked[..2], [asked.len() as u8 - 1, 0xE0]);
    assert_eq!(first[0], 0x30);
    let kinds: Vec<_> = events.iter().map(std::mem::discriminant).collect();
    let want = [
        Event::Stage(Stage::Connecting),
        Event::Stage(Stage::Gateway),
        Event::NeedGatewayPassword { nonce: 0 },
        Event::GatewayLimits(Default::default()),
        Event::Stage(Stage::Tls),
        Event::NeedPassword {
            nonce: 0,
            nla: true,
        },
        Event::Stage(Stage::Authenticating),
    ];
    assert_eq!(kinds, want.each_ref().map(std::mem::discriminant));
    for bytes in [&seen, &first] {
        for secret in [PASSWORD, COMPUTER_PASSWORD] {
            let wide: Vec<u8> = secret.encode_utf16().flat_map(u16::to_le_bytes).collect();
            for s in [secret.as_bytes(), &wide] {
                assert!(!bytes.windows(s.len()).any(|w| w == s));
            }
        }
    }
}

/// Reviewer's point 4: what the gateway forbids is not even announced to the computer.
#[test]
fn a_forbidden_clipboard_or_folder_has_no_channel() {
    for (flags, clipboard, folders) in [
        (0, true, true),
        (0x8, false, true),
        (0x1, true, false),
        (0x4000_0000, false, false),
    ] {
        // TLS without NLA: the first message is the MCS Connect Initial with the names of the channels.
        let (_, _, _, first, _) = whole_way(1, flags);
        let has = |name: &[u8]| first.windows(name.len()).any(|w| w == name);
        assert!(has(b"drdynvc"), "the channel list");
        assert_eq!(
            (has(b"cliprdr"), has(b"rdpdr")),
            (clipboard, folders),
            "{flags:#x}"
        );
    }
}

#[test]
fn only_keys_and_the_mouse_put_the_idle_limit_off() {
    let start = std::time::Instant::now();
    let later = start + Duration::from_secs(60);
    let mut idle = crate::Idle(start);
    let limit = Duration::from_secs(600);
    for c in [
        Command::Visible(true),
        Command::ClipboardAvailable,
        Command::ReleaseAll,
    ] {
        idle.note(&c, later);
    }
    assert_eq!(idle.deadline(Some(limit)), Some(start + limit));
    idle.note(&Command::MouseMove { x: 1, y: 1 }, later);
    assert_eq!(idle.deadline(Some(limit)), Some(later + limit));
    assert_eq!(idle.deadline(None), None);
    // The largest number of minutes a gateway can say.
    let _ = idle.deadline(Some(Duration::from_secs(u64::from(u32::MAX) * 60)));
}

fn handover() -> redirect::Handover {
    redirect::Handover {
        session_id: 9,
        routing_token: "Cookie: msts=4242".into(),
        username: Zeroizing::new("someone".into()),
        guid: Zeroizing::new(vec![0x47, 0x00]),
        password: Zeroizing::new(vec![0x6F, 0x00]),
        certificate_sha256: [1; 32],
    }
}

fn leg() -> Leg {
    Leg {
        peer: Peer::Gateway {
            host: COMPUTER.into(),
            port: 3390,
        },
        server_name: COMPUTER.into(),
        legacy_graphics: false,
        nla: true,
        handovers: 0,
        clipboard: ClipboardMode::Text,
        clip: Default::default(),
        devices: Default::default(),
        idle: None,
    }
}

/// A server's handover stays in the tunnel: the old channel is closed, a new one to the same computer opened, nobody signs in
/// to the gateway again, and what the old channel still had is dropped.
#[test]
fn a_handover_is_another_channel_in_the_same_tunnel() {
    #[derive(Clone, Copy, PartialEq)]
    enum End {
        /// The client closes the channel.
        Client,
        /// Both do at the same time; both are answered.
        Both,
        /// The gateway did, and the client had seen it.
        Gateway,
    }
    let gateway = |end: End| {
        move |l: TcpListener, c: Cert| {
            let mut s = Srv::accept(&l, &c);
            s.open();
            if end != End::Client {
                s.send(&frame(CLOSE_CHANNEL));
            }
            if end != End::Gateway {
                assert_eq!(s.packet().unwrap(), CLOSE_CHANNEL);
            }
            if end != End::Client {
                assert_eq!(s.packet().unwrap(), CLOSE_CHANNEL_OK);
            } else {
                s.send(&frame(&data(b"the old desktop")));
            }
            if end != End::Gateway {
                s.send(&frame(CLOSE_CHANNEL_OK));
            }
            s.answer(&channel_create(), CHANNEL_OK);
            let asked = read_tpkt(&mut s);
            s.write_all(&confirm(1)).unwrap();
            l.set_nonblocking(true).unwrap();
            assert!(l.accept().is_err(), "no second connection");
            asked
        }
    };
    for end in [End::Client, End::Both, End::Gateway] {
        let config = crate::connector_config(&request(1, None)).unwrap();
        let (ran, asked, r) = with_line(NORMAL, gateway(end), async |mut line| {
            if end == End::Gateway {
                use tokio::io::AsyncReadExt as _;
                assert_eq!(line.read(&mut [0; 8]).await.unwrap(), 0);
            }
            follow_handover(
                &mut Out::nowhere(),
                Some(line),
                &leg(),
                &config,
                &handover(),
            )
            .await
            .map(drop)
        });
        assert!(ran.result.is_ok());
        assert!(asked.windows(19).any(|w| w == b"Cookie: msts=4242\r\n"));
        // The fake computer picks TLS instead of RDSTLS, which ends it as on a direct connection.
        let (kind, phase, _) = r.unwrap().unwrap_err();
        assert_eq!(
            (kind, phase),
            (FailKind::RedirectRefused, FailPhase::Redirection)
        );
    }
}

/// Without its tunnel a handover ends: there is no way beside the gateway.
#[test]
fn a_handover_never_goes_beside_the_gateway() {
    let config = crate::connector_config(&request(1, None)).unwrap();
    let mut out = Out::nowhere();
    let r = runtime().block_on(follow_handover(
        &mut out,
        None,
        &leg(),
        &config,
        &handover(),
    ));
    let (kind, _, text) = r.map(drop).unwrap_err();
    assert_eq!(kind, FailKind::Engine);
    assert!(text.contains("tunnel is gone"), "{text}");
}

#[test]
fn a_closed_session_names_the_gateways_reason() {
    use tokio::io::AsyncReadExt as _;
    for (code, want) in [
        (0x8007_59F6_u32, Some("time limit")),
        (0x4D4, Some("administrator")),
        (0, None),
        (0x8007_04CA, None),
    ] {
        let (_, _, end) = with_line(
            NORMAL,
            move |l, c| {
                let mut s = Srv::accept(&l, &c);
                s.open();
                s.send(&frame(&error(0x10, 12, 8, code)));
                s.packet().unwrap()
            },
            async |mut line| {
                let r = line.read_u8().await.unwrap_err();
                let eof = r.kind() == io::ErrorKind::UnexpectedEof;
                assert_eq!(eof, want.is_none(), "{r}");
                line.gateway_end()
            },
        );
        match (end.unwrap(), want) {
            (None, None) => {}
            (Some((kind, text)), Some(want)) => {
                assert_eq!(kind, FailKind::GatewayEnded);
                assert!(text.contains(want), "{text}");
            }
            (e, _) => panic!("{code:#x}: {e:?}"),
        }
    }
}

// ---- the parsers alone: cuts, lies, noise ----

/// xorshift64: the same noise in every run.
struct Noise(u64);

impl Noise {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    /// `bytes` with a few of them changed, some cut away or some added.
    fn spoil(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut v = bytes.to_vec();
        for _ in 0..1 + self.below(4) {
            let at = self.below(v.len());
            match self.below(4) {
                0 => v.truncate(at),
                1 => v.insert(at, self.next() as u8),
                2 if !v.is_empty() => v[at] = [0, 0xFF, 0x7F, 0x80][self.below(4)],
                _ if !v.is_empty() => v[at] = self.next() as u8,
                _ => {}
            }
        }
        v
    }
}

/// Reads everything a tunnel gives for `wire`, which arrives in pieces of `piece`.
fn read_all(wire: &[u8], piece: usize, buffer: usize) -> (Vec<u8>, io::Result<()>) {
    use tokio::io::AsyncReadExt as _;
    runtime().block_on(async {
        // The other direction is big enough for every answer: nobody reads it.
        let (mut far, near) = tokio::io::duplex(1 << 20);
        let mut t = Tunnel::new(near, &[]).unwrap();
        t.open();
        let feed = async {
            for p in wire.chunks(piece.max(1)) {
                if far.write_all(p).await.is_err() {
                    break;
                }
                tokio::task::yield_now().await;
            }
            let _ = far.shutdown().await;
            far
        };
        let read = async {
            let (mut all, mut buf) = (Vec::new(), vec![0; buffer]);
            loop {
                match t.read(&mut buf).await {
                    Ok(0) => return (all, Ok(())),
                    Ok(n) => all.extend(&buf[..n]),
                    Err(e) => return (all, Err(e)),
                }
            }
        };
        let (_far, r) = tokio::join!(feed, read);
        r
    })
}

/// However the bytes are cut into packets, frames, messages and reads, the same stream comes out.
#[test]
fn data_survives_every_way_to_cut_it() {
    let mut rng = Noise(0x5EED);
    for round in 0..60 {
        let sent: Vec<u8> = (0..rng.below(20_000)).map(|_| rng.next() as u8).collect();
        // Packets, some with bytes beyond their data, some empty, with others between them.
        let mut packets = Vec::new();
        let mut rest = &sent[..];
        while !rest.is_empty() {
            let n = (1 + rng.below(5000)).min(rest.len());
            let mut p = data(&rest[..n]);
            if rng.below(3) == 0 {
                let more = rng.below(300);
                p.extend(vec![0xEE; more]);
                let len = p.len() as u32;
                p[4..8].copy_from_slice(&len.to_le_bytes());
            }
            packets.extend(p);
            rest = &rest[n..];
            match rng.below(5) {
                0 => packets.extend(data(b"")),
                1 => packets.extend(KEEPALIVE),
                // A service message, a type nobody knows.
                2 => packets.extend([0xB, 0, 0, 0, 12, 0, 0, 0, 2, 0, b'h', 0]),
                3 => packets.extend([0x77, 0, 0, 0, 9, 0, 0, 0, 1]),
                _ => {}
            }
        }
        packets.extend(CLOSE_CHANNEL);
        let mut wire = Vec::new();
        let mut rest = &packets[..];
        let mut inside = false;
        while !rest.is_empty() {
            let n = (1 + rng.below(70_000)).min(rest.len());
            let last = n == rest.len() || rng.below(2) == 0;
            let first = if inside { 0x00 } else { 0x02 } | if last { 0x80 } else { 0 };
            wire.extend(raw_frame(first, &rest[..n]));
            inside = !last;
            rest = &rest[n..];
            if rng.below(3) == 0 {
                wire.extend(raw_frame(0x89, &vec![1; rng.below(126)]));
            }
            if rng.below(4) == 0 {
                wire.extend(raw_frame(0x8A, b""));
            }
        }
        let (got, end) = read_all(&wire, 1 + rng.below(40_000), 1 + rng.below(9_000));
        assert!(
            got == sent,
            "round {round}: {} of {}",
            got.len(),
            sent.len()
        );
        end.unwrap();
    }
}

/// Reviewer's point 3: spoiled bytes end in an error or a shorter stream, never in a panic, a hang or a large allocation.
#[test]
fn spoiled_bytes_never_break_the_readers() {
    let mut rng = Noise(0xBAD);
    let mut good = frame(&data(b"some data for the desktop"));
    good.extend(raw_frame(0x89, b"ping"));
    good.extend(raw_frame(0x02, KEEPALIVE));
    good.extend(raw_frame(0x80, &data(&[7; 300])));
    good.extend(frame(CLOSE_CHANNEL));
    for _ in 0..4000 {
        let _ = read_all(&rng.spoil(&good), 1 + rng.below(50), 64);
    }
    let consent = tunnel_with_consent("hello");
    for _ in 0..50_000 {
        let body = |p: &[u8]| p.get(8..).unwrap_or_default().to_vec();
        let _ = packet::handshake_response(&body(&rng.spoil(HANDSHAKE_OK)));
        let _ = packet::tunnel_response(&body(&rng.spoil(&consent)));
        let _ = packet::tunnel_auth_response(&body(&rng.spoil(&auth_ok(1, 5))));
        let _ = packet::channel_response(&body(&rng.spoil(CHANNEL_OK)));
    }
    let http: &[u8] = b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: NTLM TlRMTVNTUAACAAAA\r\n\
        Transfer-Encoding: chunked\r\n\r\n5;x=1\r\nhello\r\n0\r\nTrailer: 1\r\n\r\nHTTP";
    runtime().block_on(async {
        for _ in 0..20_000 {
            let bytes = rng.spoil(http);
            let mut rest = Vec::new();
            if let Ok((r, _)) = http::read(&mut &bytes[..], &mut rest).await {
                let _ = (r.scheme(), r.token(Scheme::Ntlm), r.schemes());
            }
        }
        // Unspoiled, it is skipped to the last byte.
        let mut rest = Vec::new();
        let (r, reuse) = http::read(&mut &http[..], &mut rest).await.unwrap();
        assert!(reuse && r.token(Scheme::Ntlm).unwrap().starts_with(b"NTLMSSP\0"));
        assert_eq!(rest, b"HTTP");
    });
}

/// `user@SERVER` is a local account only when SERVER is the name the gateway gives itself.
#[test]
fn a_local_account_may_be_typed_with_the_gateways_name() {
    let pair = |id: u16, text: &str| {
        let value: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let mut b = id.to_le_bytes().to_vec();
        b.extend((value.len() as u16).to_le_bytes());
        b.extend(value);
        b
    };
    let challenge = |pairs: &[Vec<u8>]| {
        let info = pairs.concat();
        let mut b = b"NTLMSSP\0\x02\0\0\0".to_vec();
        b.resize(40, 0);
        b.extend((info.len() as u16).to_le_bytes());
        b.extend((info.len() as u16).to_le_bytes());
        b.extend(56u32.to_le_bytes());
        b.resize(56, 0);
        b.extend(info);
        b
    };
    let own = challenge(&[
        pair(2, "CORP"),
        pair(1, "EDGE-GW"),
        pair(3, "edge-gw.corp.test"),
        pair(0, ""),
    ]);
    let server = computer_name(&own);
    assert_eq!(server.as_deref(), Some("EDGE-GW"));
    let s = server.as_deref();
    assert_eq!(
        local_account("ann@edge-gw", "", s),
        Some(("ann", "EDGE-GW"))
    );
    for (user, domain) in [
        ("ann@corp.test", ""),
        ("ann@CORP", ""),
        ("ann", ""),
        ("@EDGE-GW", ""),
        ("ann@EDGE-GW", "CORP"),
    ] {
        assert_eq!(local_account(user, domain, s), None, "{user}");
    }
    assert_eq!(local_account("ann@edge-gw", "", None), None);
    // Without a name, too long, cut anywhere: no name, and no panic.
    assert_eq!(
        computer_name(&challenge(&[pair(2, "CORP"), pair(0, "")])),
        None
    );
    assert_eq!(
        computer_name(&challenge(&[pair(1, "A-NAME-OF-17-CHARS")])),
        None
    );
    for n in 0..own.len() {
        let _ = computer_name(&own[..n]);
    }
    let mut far = own;
    far[44..48].fill(0xff);
    assert_eq!(computer_name(&far), None);
}

/// A hostile NTLM challenge: sspi reads it, this is the check that it can.
#[test]
fn spoiled_challenges_never_break_the_sign_in() {
    let c = cert(GATEWAY);
    let g = request(1, None).gateway.unwrap();
    let id = AuthIdentity {
        username: Username::new(USER, Some("EDGE")).unwrap(),
        password: PASSWORD.to_string().into(),
    };
    let mut rng = Noise(0xC4A1);
    for round in 0..3000 {
        let mut client = SignIn::new(&c.der);
        let hello = client.negotiate().unwrap();
        let (_, challenge) = accept(&mut Ntlm::new(), &id, &hello).unwrap();
        let bytes = if round == 0 {
            challenge
        } else {
            rng.spoil(&challenge)
        };
        let secret = SecretText(Zeroizing::new(PASSWORD.into()));
        let r = client.authenticate(&g, secret, &bytes);
        assert!(round > 0 || r.is_ok());
    }
}

/// RFC 6455's rules a server can break.
#[test]
fn frames_against_the_rules_are_refused() {
    let cases: [(&[u8], &str); 13] = [
        (&[0xC2, 1, 0], "extension"),
        (&[0x82, 0x81, 1, 2, 3, 4, 0], "masked"),
        (&[0x81, 1, b'a'], "unexpected type"),
        (&[0x83, 0], "unexpected type"),
        (&[0x80, 1, 0], "without a message"),
        (&[0x02, 1, 0, 0x82, 1, 0], "inside another"),
        (&[0x09, 0], "fragmented"),
        (&[0x89, 126, 0, 126], "too long"),
        (&[0x88, 1, 3], "half a code"),
        (&[0x82, 126, 0, 5], "shortest"),
        (&[0x82, 127, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF], "shortest"),
        (&[0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0], "too long"),
        (&[0x82, 127, 0, 0, 0, 0, 0, 0x10, 0, 1], "too long"),
    ];
    for (bytes, want) in cases {
        let mut d = ws::Decoder::default();
        let mut at = 0;
        let e = loop {
            match d.next(&bytes[at..]) {
                Ok((_, ws::Item::More)) => panic!("{bytes:?} was taken"),
                Ok((n, _)) => at += n,
                Err(e) => break e,
            }
        };
        assert!(e.0.contains(want), "{bytes:?}: {}", e.0);
    }
}

#[test]
fn answers_that_could_be_read_in_two_ways_are_refused() {
    let read = |bytes: &'static [u8]| {
        runtime().block_on(async { http::read(&mut &bytes[..], &mut Vec::new()).await })
    };
    for bad in [
        &b"HTTP/1.1 401 x\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\nab"[..],
        b"HTTP/1.1 401 x\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n",
        b"HTTP/1.1 401 x\r\nContent-Length: -1\r\n\r\n",
        b"HTTP/1.1 401 x\r\nContent-Length: +1\r\n\r\na",
        b"HTTP/1.1 401 x\r\nTransfer-Encoding: gzip\r\n\r\n",
        b"HTTP/1.1 401 x\r\nTransfer-Encoding: chunked\r\n\r\n-5\r\n",
        b"HTTP/1.1 401 x\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFF\r\n",
        b"HTTP/1.1 401 x\r\nWWW-Authenticate : NTLM\r\n\r\n",
        b"HTTP/1.1 401 x\r\n folded\r\n\r\n",
        b"HTTP/1.1 401 x\r\nA: b\nC: d\r\n\r\n",
        b"HTTP/2 401\r\n\r\n",
        b"HTTP/1.1 40\r\n\r\n",
        b"HTTP/1.1 0401 x\r\n\r\n",
    ] {
        assert!(
            matches!(read(bad), Err(ReadError::Bad(_))),
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
    // Too long, each in its way.
    let mut long = b"HTTP/1.1 401 x\r\nA: ".to_vec();
    long.extend(vec![b'a'; 20 << 10]);
    let mut many = b"HTTP/1.1 401 x\r\n".to_vec();
    many.extend(b"A: b\r\n".repeat(65));
    many.extend(b"\r\n");
    for bytes in [long, many] {
        let r = runtime().block_on(http::read(&mut &bytes[..], &mut Vec::new()));
        assert!(matches!(r, Err(ReadError::Bad(_))));
    }
    // A page that is too long to skip costs the connection, nothing else.
    let (_, reuse) = read(b"HTTP/1.1 401 x\r\nContent-Length: 99999999\r\n\r\n").unwrap();
    assert!(!reuse);
}

#[test]
fn only_plain_names_go_into_a_request() {
    for ok in ["gw.example.test", "10.0.0.1", "fe80::1%en0", "a_b-c"] {
        assert!(valid_host(ok), "{ok}");
    }
    for bad in [
        "",
        "-x",
        "a b",
        "a\r\nX: y",
        "a/b",
        "u@h",
        "[::1]",
        "gwé",
        "a\0",
    ] {
        assert!(!valid_host(bad), "{bad:?}");
    }
    assert!(!valid_host(&"a".repeat(256)));
    let id = |h, p| Identity::new(h, p, [1; 32]).host;
    assert_eq!(id("gw", 443), "gw");
    assert_eq!(id("gw", 8443), "gw:8443");
    assert_eq!(id("fe80::1", 443), "[fe80::1]");
}
