//! The real helper binary, driven through `myxterm_vnc::Client`, against small fake RFB servers on loopback (design
//! gate VNC-ENGINE-R3 §7 tests 11-21). No VNC server needed: these run everywhere. The server side asserts the
//! exact bytes the helper sends, including what it must never send.

use myxterm_remote_display::framebuffer::Framebuffer;
use myxterm_remote_display::supervisor::Update;
use myxterm_rfb::PixelFormat;
use myxterm_rfb::messages::{
    self, ENCODINGS, ENCODINGS_WITH_CLIPBOARD, ext_clipboard as x, ext_clipboard_caps,
    ext_clipboard_notify, ext_clipboard_provide, ext_clipboard_provide_len, ext_clipboard_request,
};
use myxterm_vnc::Client;
use myxterm_vnc::clipboard::{Outgoing, RemoteClip, ServerCaps, Wire, local_text};
use myxterm_vnc::proto::{
    Auth, ClipboardMode, CloseReason, Command, CredentialKind, Event, FailKind, FailPhase,
    MAX_PIXELS, MAX_SIDE, Request, Secret, Transport, allowed, engine_error, timeout_at,
};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const ENGINE: &str = env!("CARGO_BIN_EXE_myxterm-vnc-engine");
const NAME: &str = "vnc.example.test";

fn request(port: u16, allowed: u32, pin: Option<[u8; 32]>) -> Request {
    Request {
        transport: Transport::Tcp,
        host: "127.0.0.1".into(),
        port,
        tls_name: NAME.into(),
        allowed,
        max_width: MAX_SIDE,
        max_height: MAX_SIDE,
        max_pixels: 1920 * 1080,
        pin,
        clipboard: ClipboardMode::Text,
    }
}

/// The app's side: the client plus everything it has seen.
struct App {
    client: Client,
    wake: Receiver<()>,
    seen: Vec<Update<Event>>,
    /// How far [`App::next`] has looked.
    at: usize,
}

impl App {
    fn start(req: Request) -> App {
        let (tx, wake) = channel();
        let client = Client::spawn(
            Path::new(ENGINE),
            req,
            Box::new(move || {
                let _ = tx.send(());
            }),
        )
        .expect("spawn engine");
        App {
            client,
            wake,
            seen: Vec::new(),
            at: 0,
        }
    }

    /// The next update (after the last one returned) matching `f`; panics after 20 s or when the helper exits first.
    fn next(&mut self, what: &str, f: impl Fn(&Update<Event>) -> bool) -> &Update<Event> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(i) = self.seen[self.at..].iter().position(&f) {
                self.at += i + 1;
                return &self.seen[self.at - 1];
            }
            if let Some(Update::Exited(_)) = self.seen.last() {
                panic!("helper exited before {what}: {:?}", self.seen);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for {what}; saw {:?}",
                self.seen
            );
            let _ = self.wake.recv_timeout(left.min(Duration::from_millis(200)));
            self.client.poll(&mut self.seen);
        }
    }

    fn event(&mut self, what: &str, f: impl Fn(&Event) -> bool) -> &Event {
        match self.next(what, |u| matches!(u, Update::Event(e) if f(e))) {
            Update::Event(e) => e,
            Update::Exited(_) => unreachable!(),
        }
    }

    /// Waits until the app's framebuffer satisfies `f` (frames end with a wake-up, not an event).
    fn picture(&mut self, what: &str, f: impl Fn(&Framebuffer) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.client.with_framebuffer(|fb| f(fb)) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; saw {:?}",
                self.seen
            );
            let _ = self.wake.recv_timeout(Duration::from_millis(100));
            self.client.poll(&mut self.seen);
            if let Some(Update::Exited(_)) = self.seen.last() {
                panic!("helper exited before {what}: {:?}", self.seen);
            }
        }
    }

    fn send(&self, c: Command) {
        assert!(self.client.send(&c), "command queue full");
    }

    /// Waits for `Security` and answers `Go`.
    fn go(&mut self) -> (u8, u8) {
        let (minor, chosen, nonce) =
            match self.event("Security", |e| matches!(e, Event::Security { .. })) {
                Event::Security {
                    minor,
                    chosen,
                    nonce,
                    ..
                } => (*minor, *chosen, *nonce),
                _ => unreachable!(),
            };
        self.send(Command::Go { nonce });
        (minor, chosen)
    }

    fn password_nonce(&mut self, kind: CredentialKind) -> u64 {
        match self.event("NeedPassword", |e| matches!(e, Event::NeedPassword { .. })) {
            Event::NeedPassword { nonce, kind: k } => {
                assert_eq!(*k, kind);
                *nonce
            }
            _ => unreachable!(),
        }
    }

    fn failure(&mut self) -> (FailPhase, FailKind, [u32; 10], String) {
        match self.event("Failed", |e| matches!(e, Event::Failed { .. })) {
            Event::Failed {
                phase,
                kind,
                numbers,
                detail,
            } => (*phase, *kind, *numbers, detail.to_string()),
            _ => unreachable!(),
        }
    }

    /// The helper exited without a `Failed` event.
    fn quiet_exit(&mut self) {
        self.next("exit", |u| matches!(u, Update::Exited(_)));
        assert!(
            !self
                .seen
                .iter()
                .any(|u| matches!(u, Update::Event(Event::Failed { .. }))),
            "{:?}",
            self.seen
        );
    }
}

/// The BGRA pixel at (`x`, `y`).
fn pixel(fb: &Framebuffer, x: usize, y: usize) -> [u8; 4] {
    let at = y * fb.stride() + x * 4;
    fb.data()[at..at + 4].try_into().unwrap()
}

fn secret(s: &str) -> Secret {
    Secret::new(Zeroizing::new(s.to_string())).unwrap()
}

fn server<T: Send + 'static>(
    f: impl FnOnce(TcpStream) -> T + Send + 'static,
) -> (u16, JoinHandle<T>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        s.set_nodelay(true).unwrap();
        f(s)
    });
    (port, h)
}

fn read_n(s: &mut impl Read, n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    s.read_exact(&mut v)
        .unwrap_or_else(|e| panic!("reading {n} bytes: {e}"));
    v
}

/// Everything the client sends within `ms` (until it is quiet or closes).
fn drain(s: &mut TcpStream, ms: u64) -> Vec<u8> {
    s.set_read_timeout(Some(Duration::from_millis(ms))).unwrap();
    let mut got = Vec::new();
    let mut b = [0u8; 4096];
    loop {
        match s.read(&mut b) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&b[..n]),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => break,
            Err(_) => break,
        }
    }
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    got
}

/// The client closed the connection within `ms` without sending a byte first.
fn closed_silently(s: &mut TcpStream, ms: u64) -> bool {
    s.set_read_timeout(Some(Duration::from_millis(ms))).unwrap();
    let mut b = [0u8; 64];
    match s.read(&mut b) {
        Ok(0) => true,
        Ok(_) => false,
        // A reset is a close too; a timeout is not.
        Err(e) => !matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut),
    }
}

fn server_init(w: u16, h: u16, name: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&w.to_be_bytes());
    v.extend_from_slice(&h.to_be_bytes());
    // 32 bpp, depth 24, little-endian, true colour, 255/255/255, shifts 16/8/0.
    v.extend_from_slice(&[32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0, 0, 0, 0]);
    v.extend_from_slice(&(name.len() as u32).to_be_bytes());
    v.extend_from_slice(name);
    v
}

/// What the client sends right after ServerInit with the clipboard on (every test's default): SetPixelFormat,
/// SetEncodings with the extended clipboard last, then (shown) a full request.
fn after_init() -> Vec<u8> {
    after_init_with(&ENCODINGS_WITH_CLIPBOARD)
}

fn after_init_with(list: &[i32]) -> Vec<u8> {
    let mut v = messages::set_pixel_format(&PixelFormat::BGRX32).to_vec();
    let (e, n) = messages::set_encodings(list).unwrap();
    v.extend_from_slice(&e[..n]);
    v
}

/// A FramebufferUpdate with one Raw rect of `w` x `h` pixels, all `bgrx`.
fn raw_update(x: u16, y: u16, w: u16, h: u16, bgrx: [u8; 4]) -> Vec<u8> {
    let mut v = vec![0, 0, 0, 1];
    for n in [x, y, w, h] {
        v.extend_from_slice(&n.to_be_bytes());
    }
    v.extend_from_slice(&0i32.to_be_bytes());
    for _ in 0..usize::from(w) * usize::from(h) {
        v.extend_from_slice(&bgrx);
    }
    v
}

/// The server side of a 3.8 handshake with security type None, up to (and including) SetEncodings.
fn none_38(s: &mut TcpStream, w: u16, h: u16) {
    none_38_then(s, w, h, &after_init());
}

/// [`none_38`], with what the client must send after ServerInit.
fn none_38_then(s: &mut TcpStream, w: u16, h: u16, init: &[u8]) {
    s.write_all(b"RFB 003.008\n").unwrap();
    assert_eq!(read_n(s, 12), b"RFB 003.008\n");
    s.write_all(&[1, 1]).unwrap();
    assert_eq!(read_n(s, 1), [1], "chose None");
    s.write_all(&[0, 0, 0, 0]).unwrap();
    assert_eq!(read_n(s, 1), [1], "ClientInit shared = 1");
    s.write_all(&server_init(w, h, b"desk")).unwrap();
    assert_eq!(read_n(s, init.len()), init);
}

/// The app's side of [`none_38`] up to `Connected`.
fn connect_none(app: &mut App) {
    assert_eq!(app.go(), (8, 1));
    app.event("Connected", |e| matches!(e, Event::Connected { .. }));
}

#[test]
fn none_38_sends_exactly_the_expected_bytes_and_draws_the_first_picture() {
    let (port, srv) = server(|mut s| {
        none_38(&mut s, 64, 32);
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(false, 0, 0, 64, 32),
            "first: full"
        );
        s.write_all(&raw_update(1, 2, 2, 1, [10, 20, 30, 0]))
            .unwrap();
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(true, 0, 0, 64, 32),
            "then incremental"
        );
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    assert_eq!(app.go(), (8, 1));
    match app.event("Connected", |e| matches!(e, Event::Connected { .. })) {
        Event::Connected {
            width,
            height,
            tls,
            auth,
            name,
        } => {
            assert_eq!((*width, *height, *tls, *auth), (64, 32, false, Auth::None));
            assert_eq!(name.as_str(), "desk");
        }
        _ => unreachable!(),
    }
    app.picture("the first picture", |fb| {
        pixel(fb, 1, 2) == [10, 20, 30, 255] && pixel(fb, 2, 2) == [10, 20, 30, 255]
    });
    srv.join().unwrap();
}

#[test]
fn vnc_auth_33_answers_the_challenge_and_sends_nothing_before_go() {
    let challenge: [u8; 16] = *b"0123456789abcdef";
    let (port, srv) = server(move |mut s| {
        s.write_all(b"RFB 003.003\n").unwrap();
        assert_eq!(read_n(&mut s, 12), b"RFB 003.003\n");
        let mut t = 2u32.to_be_bytes().to_vec();
        t.extend_from_slice(&challenge);
        s.write_all(&t).unwrap();
        // The app waits 600 ms before its Go: nothing may arrive meanwhile.
        assert!(drain(&mut s, 400).is_empty(), "a byte before Go");
        assert_eq!(
            read_n(&mut s, 16),
            myxterm_rfb::vncauth::response(b"s3cret", &challenge)
        );
        s.write_all(&[0, 0, 0, 0]).unwrap();
        assert_eq!(read_n(&mut s, 1), [1]);
        s.write_all(&server_init(800, 600, b"lab")).unwrap();
        assert_eq!(read_n(&mut s, after_init().len()), after_init());
    });
    let mut app = App::start(request(port, allowed::VNC_AUTH, None));
    let nonce = match app.event("Security", |e| matches!(e, Event::Security { .. })) {
        Event::Security {
            minor,
            offered,
            chosen,
            nonce,
        } => {
            assert_eq!((*minor, *chosen, offered.count()), (3, 2, 1));
            *nonce
        }
        _ => unreachable!(),
    };
    std::thread::sleep(Duration::from_millis(600));
    app.send(Command::Go { nonce });
    let n = app.password_nonce(CredentialKind::Password);
    app.send(Command::Credentials {
        nonce: n,
        user: None,
        password: secret("s3cret"),
    });
    match app.event("Connected", |e| matches!(e, Event::Connected { .. })) {
        Event::Connected { auth, tls, .. } => assert_eq!((*auth, *tls), (Auth::VncAuth, false)),
        _ => unreachable!(),
    }
    srv.join().unwrap();
}

#[test]
fn a_wrong_password_and_a_lockout_are_auth_failures_with_the_servers_reason() {
    // 3.7: no reason.
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.007\n").unwrap();
        read_n(&mut s, 12);
        s.write_all(&[1, 2]).unwrap();
        assert_eq!(read_n(&mut s, 1), [2]);
        s.write_all(&[7; 16]).unwrap();
        read_n(&mut s, 16);
        s.write_all(&[0, 0, 0, 1]).unwrap();
    });
    let mut app = App::start(request(port, allowed::VNC_AUTH, None));
    app.go();
    let n = app.password_nonce(CredentialKind::Password);
    app.send(Command::Credentials {
        nonce: n,
        user: None,
        password: secret("nope"),
    });
    let (phase, kind, numbers, detail) = app.failure();
    assert_eq!(
        (phase, kind, numbers[0], detail.as_str()),
        (FailPhase::Auth, FailKind::AuthFailed, 0, "")
    );
    srv.join().unwrap();
    // 3.8: status 2 (too many attempts) with a reason, escaped.
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.008\n").unwrap();
        read_n(&mut s, 12);
        s.write_all(&[1, 2]).unwrap();
        read_n(&mut s, 1);
        s.write_all(&[7; 16]).unwrap();
        read_n(&mut s, 16);
        let reason = b"locked\x1b[31m out";
        let mut v = vec![0, 0, 0, 2];
        v.extend_from_slice(&(reason.len() as u32).to_be_bytes());
        v.extend_from_slice(reason);
        s.write_all(&v).unwrap();
    });
    let mut app = App::start(request(port, allowed::VNC_AUTH, None));
    app.go();
    let n = app.password_nonce(CredentialKind::Password);
    app.send(Command::Credentials {
        nonce: n,
        user: None,
        password: secret("nope"),
    });
    let (_, kind, numbers, detail) = app.failure();
    assert_eq!((kind, numbers[0]), (FailKind::AuthFailed, 1));
    assert_eq!(detail, "locked\\u{1b}[31m out");
    srv.join().unwrap();
}

/// Review F2: with only TLS allowed, a 3.3 lockout is read as the server's refusal (numbers[0] = 1, its reason under
/// Details) and only our version line is sent; a 3.3 server that closes before its type word is the policy failure,
/// not "connection closed".
#[test]
fn a_3_3_lockout_below_the_policy_is_a_refusal_and_a_close_is_the_policy_failure() {
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.003\n").unwrap();
        assert_eq!(read_n(&mut s, 12), b"RFB 003.003\n");
        let reason = b"Too many security failures";
        let mut v = vec![0, 0, 0, 0];
        v.extend_from_slice(&(reason.len() as u32).to_be_bytes());
        v.extend_from_slice(reason);
        s.write_all(&v).unwrap();
        drain(&mut s, 500)
    });
    let mut app = App::start(request(port, allowed::TLS, None));
    let (phase, kind, numbers, detail) = app.failure();
    assert_eq!(
        (phase, kind, numbers[0], numbers[1]),
        (FailPhase::Negotiate, FailKind::Refused, 1, 3)
    );
    assert_eq!(detail, "Too many security failures");
    assert!(
        srv.join().unwrap().is_empty(),
        "nothing after the version line"
    );

    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.003\n").unwrap();
        read_n(&mut s, 12);
        // Closes before the type word.
    });
    let mut app = App::start(request(port, allowed::TLS, None));
    let (_, kind, numbers, _) = app.failure();
    assert_eq!((kind, numbers[0]), (FailKind::VersionCannotMeetPolicy, 3));
    srv.join().unwrap();
}

#[test]
fn a_server_byte_while_the_app_decides_is_a_failure() {
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.008\n").unwrap();
        read_n(&mut s, 12);
        s.write_all(&[2, 1, 2]).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        s.write_all(&[0xAA]).unwrap();
        // Nothing was sent after the version line.
        assert!(closed_silently(&mut s, 5_000));
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    app.event("Security", |e| matches!(e, Event::Security { .. }));
    let (phase, kind, numbers, _) = app.failure();
    assert_eq!(
        (phase, kind, numbers[0]),
        (
            FailPhase::Negotiate,
            FailKind::UnexpectedData,
            timeout_at::GO_WAIT
        )
    );
    srv.join().unwrap();
}

#[test]
fn a_server_that_closes_while_the_password_is_asked_is_reported_at_once() {
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.008\n").unwrap();
        read_n(&mut s, 12);
        s.write_all(&[1, 2]).unwrap();
        read_n(&mut s, 1);
        s.write_all(&[7; 16]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        drop(s);
    });
    let mut app = App::start(request(port, allowed::VNC_AUTH, None));
    app.go();
    app.password_nonce(CredentialKind::Password);
    let t = Instant::now();
    let (phase, kind, numbers, _) = app.failure();
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "reported when it happened, not after an answer"
    );
    assert_eq!(
        (phase, kind),
        (FailPhase::Auth, FailKind::ClosedBeforeConnected)
    );
    assert_eq!(numbers[0], 3, "stage Authenticating");
    srv.join().unwrap();
}

#[test]
fn a_go_with_another_nonce_is_refused_and_nothing_is_sent() {
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.008\n").unwrap();
        read_n(&mut s, 12);
        s.write_all(&[1, 1]).unwrap();
        assert!(closed_silently(&mut s, 10_000));
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    let nonce = match app.event("Security", |e| matches!(e, Event::Security { .. })) {
        Event::Security { nonce, .. } => *nonce,
        _ => unreachable!(),
    };
    app.send(Command::Go {
        nonce: nonce.wrapping_add(1),
    });
    let (phase, kind, numbers, _) = app.failure();
    assert_eq!(
        (phase, kind, numbers[0]),
        (FailPhase::Negotiate, FailKind::Engine, engine_error::NONCE)
    );
    srv.join().unwrap();
}

#[test]
fn a_disconnect_while_the_app_decides_sends_nothing() {
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.008\n").unwrap();
        read_n(&mut s, 12);
        s.write_all(&[1, 2]).unwrap();
        assert!(closed_silently(&mut s, 10_000));
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    app.event("Security", |e| matches!(e, Event::Security { .. }));
    app.client.disconnect();
    srv.join().unwrap();
}

#[test]
fn credentials_of_the_wrong_shape_or_nonce_are_refused_with_nothing_sent() {
    for (user, wrong_nonce, kind) in [
        (Some("admin"), false, FailKind::CredentialShape),
        (None, true, FailKind::Engine),
    ] {
        let (port, srv) = server(|mut s| {
            s.write_all(b"RFB 003.008\n").unwrap();
            read_n(&mut s, 12);
            s.write_all(&[1, 2]).unwrap();
            read_n(&mut s, 1);
            s.write_all(&[7; 16]).unwrap();
            assert!(closed_silently(&mut s, 10_000), "no response may be sent");
        });
        let mut app = App::start(request(port, allowed::VNC_AUTH, None));
        // An answer before the request is discarded.
        app.send(Command::Credentials {
            nonce: 1,
            user: None,
            password: secret("early"),
        });
        app.go();
        let n = app.password_nonce(CredentialKind::Password);
        app.send(Command::Credentials {
            nonce: if wrong_nonce { n ^ 1 } else { n },
            user: user.map(secret),
            password: secret("pw"),
        });
        let (phase, k, _, _) = app.failure();
        assert_eq!((phase, k), (FailPhase::Auth, kind));
        srv.join().unwrap();
    }
}

#[test]
fn a_request_over_the_caps_is_refused_before_the_dial() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let port = l.local_addr().unwrap().port();
    let req = Request {
        max_width: MAX_SIDE,
        max_height: MAX_SIDE,
        max_pixels: MAX_PIXELS + 1,
        ..request(port, allowed::ALL, None)
    };
    let mut app = App::start(req);
    app.next("exit", |u| matches!(u, Update::Exited(_)));
    assert!(
        !app.seen
            .iter()
            .any(|u| matches!(u, Update::Event(Event::Stage(_))))
    );
    assert!(l.accept().is_err(), "the helper dialled");
}

// ---- TLS (VeNCrypt X.509) ----

struct Cert {
    der: CertificateDer<'static>,
    key: PrivateKeyDer<'static>,
}

fn self_signed() -> Cert {
    let key = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec![NAME.to_string()])
        .unwrap()
        .self_signed(&key)
        .unwrap();
    Cert {
        der: cert.der().clone(),
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    }
}

/// The server side of VeNCrypt up to the subtype acknowledgement (subtype `sub`), plus `junk` in clear after it.
fn vencrypt(s: &mut TcpStream, sub: u32, junk: &[u8]) {
    s.write_all(b"RFB 003.008\n").unwrap();
    read_n(s, 12);
    s.write_all(&[1, 19]).unwrap();
    assert_eq!(read_n(s, 1), [19]);
    s.write_all(&[0, 2]).unwrap();
    assert_eq!(read_n(s, 2), [0, 2]);
    let mut v = vec![0, 1];
    v.extend_from_slice(&sub.to_be_bytes());
    s.write_all(&v).unwrap();
    assert_eq!(read_n(s, 4), sub.to_be_bytes());
    let mut ack = vec![1];
    ack.extend_from_slice(junk);
    s.write_all(&ack).unwrap();
}

fn tls_server(cert: &Cert) -> rustls::ServerConnection {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der.clone()], cert.key.clone_key())
        .unwrap();
    rustls::ServerConnection::new(Arc::new(cfg)).unwrap()
}

#[test]
fn x509vnc_with_the_pinned_certificate_runs_the_challenge_inside_tls() {
    let cert = self_signed();
    let fp = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, srv) = server(move |mut s| {
        vencrypt(&mut s, 261, &[]);
        let mut conn = tls_server(&cert);
        let mut t = rustls::Stream::new(&mut conn, &mut s);
        let challenge = [9u8; 16];
        t.write_all(&challenge).unwrap();
        assert_eq!(
            read_n(&mut t, 16),
            myxterm_rfb::vncauth::response(b"pw", &challenge)
        );
        t.write_all(&[0, 0, 0, 0]).unwrap();
        assert_eq!(read_n(&mut t, 1), [1]);
        t.write_all(&server_init(1024, 768, b"tls desk")).unwrap();
        assert_eq!(read_n(&mut t, after_init().len()), after_init());
        assert_eq!(
            read_n(&mut t, 10),
            messages::update_request(false, 0, 0, 1024, 768)
        );
    });
    let mut app = App::start(request(port, allowed::X509_VNC, Some(fp)));
    assert_eq!(app.go(), (8, 19));
    app.event("TlsSubtype", |e| {
        matches!(e, Event::TlsSubtype { subtype: 261 })
    });
    match app.event("TlsVerified", |e| matches!(e, Event::TlsVerified { .. })) {
        Event::TlsVerified { sha256 } => assert_eq!(*sha256, fp),
        _ => unreachable!(),
    }
    let n = app.password_nonce(CredentialKind::Password);
    app.send(Command::Credentials {
        nonce: n,
        user: None,
        password: secret("pw"),
    });
    match app.event("Connected", |e| matches!(e, Event::Connected { .. })) {
        Event::Connected { tls, auth, .. } => assert_eq!((*tls, *auth), (true, Auth::X509Vnc)),
        _ => unreachable!(),
    }
    srv.join().unwrap();
}

/// Runs the TLS server until the client aborts; returns whether any application byte arrived.
fn tls_until_abort(s: &mut TcpStream, cert: &Cert) -> bool {
    let mut conn = tls_server(cert);
    let mut t = rustls::Stream::new(&mut conn, s);
    let mut b = [0u8; 64];
    matches!(t.read(&mut b), Ok(n) if n > 0)
}

#[test]
fn an_untrusted_certificate_ends_the_attempt_with_no_application_byte() {
    let cert = self_signed();
    let fp = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, srv) = server(move |mut s| {
        vencrypt(&mut s, 262, &[]);
        tls_until_abort(&mut s, &cert)
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    app.go();
    match app.event("CertUntrusted", |e| matches!(e, Event::CertUntrusted(_))) {
        Event::CertUntrusted(info) => {
            assert_eq!(info.sha256, fp);
            assert!(info.sans.iter().any(|s| s == NAME));
        }
        _ => unreachable!(),
    }
    app.quiet_exit();
    assert!(
        !app.seen
            .iter()
            .any(|u| matches!(u, Update::Event(Event::NeedPassword { .. })))
    );
    assert!(!srv.join().unwrap(), "an application byte went through TLS");
}

#[test]
fn a_changed_certificate_is_a_hard_stop_naming_the_pin() {
    let cert = self_signed();
    let (port, srv) = server(move |mut s| {
        vencrypt(&mut s, 261, &[]);
        tls_until_abort(&mut s, &cert)
    });
    let mut app = App::start(request(port, allowed::TLS, Some([5; 32])));
    app.go();
    match app.event("CertChanged", |e| matches!(e, Event::CertChanged { .. })) {
        Event::CertChanged { pinned, .. } => assert_eq!(*pinned, [5; 32]),
        _ => unreachable!(),
    }
    app.quiet_exit();
    assert!(!srv.join().unwrap());
}

#[test]
fn plaintext_after_the_subtype_ack_is_bytes_before_tls() {
    let (port, srv) = server(|mut s| {
        vencrypt(&mut s, 261, b"\x16junk");
        assert!(
            closed_silently(&mut s, 10_000),
            "no ClientHello after plaintext"
        );
    });
    let mut app = App::start(request(port, allowed::TLS, None));
    app.go();
    let (phase, kind, _, _) = app.failure();
    assert_eq!((phase, kind), (FailPhase::Tls, FailKind::BytesBeforeTls));
    srv.join().unwrap();
}

// ---- The connected session ----

#[test]
fn a_hidden_tab_asks_for_nothing_and_a_reshow_refreshes_with_its_epoch() {
    let (to_srv, from_test) = channel::<()>();
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        none_38(&mut s, 64, 32);
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(false, 0, 0, 64, 32)
        );
        to_test.send(()).unwrap();
        from_test.recv().unwrap(); // hidden now
        s.write_all(&[0, 0, 0, 0]).unwrap(); // answers the outstanding request, empty
        assert!(
            drain(&mut s, 2_000).is_empty(),
            "a hidden tab asked for an update"
        );
        to_test.send(()).unwrap();
        from_test.recv().unwrap(); // shown again
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(false, 0, 0, 64, 32),
            "one full request"
        );
        s.write_all(&raw_update(0, 0, 1, 1, [1, 2, 3, 0])).unwrap();
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(true, 0, 0, 64, 32)
        );
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    from_srv.recv().unwrap();
    app.send(Command::Visible {
        shown: false,
        epoch: 0,
    });
    std::thread::sleep(Duration::from_millis(300));
    to_srv.send(()).unwrap();
    from_srv.recv().unwrap();
    app.send(Command::Visible {
        shown: true,
        epoch: 1,
    });
    to_srv.send(()).unwrap();
    app.event("Refreshed", |e| matches!(e, Event::Refreshed { epoch: 1 }));
    srv.join().unwrap();
}

#[test]
fn a_silent_server_after_a_reshow_is_a_refresh_timeout() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        none_38(&mut s, 64, 32);
        read_n(&mut s, 10);
        s.write_all(&[0, 0, 0, 0]).unwrap();
        read_n(&mut s, 10); // the incremental request
        to_test.send(()).unwrap();
        // Then silence: the full request after the re-show is never answered.
        drain(&mut s, 15_000)
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    from_srv.recv().unwrap();
    app.send(Command::Visible {
        shown: false,
        epoch: 0,
    });
    app.send(Command::Visible {
        shown: true,
        epoch: 1,
    });
    let (phase, kind, _, _) = app.failure();
    assert_eq!(
        (phase, kind),
        (FailPhase::Session, FailKind::RefreshTimeout)
    );
    srv.join().unwrap();
}

#[test]
fn input_waits_for_connected_and_held_keys_are_released_on_hide() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        none_38(&mut s, 64, 32);
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(false, 0, 0, 64, 32),
            "no key before it"
        );
        s.write_all(&raw_update(0, 0, 1, 1, [7, 7, 7, 0])).unwrap();
        read_n(&mut s, 10);
        to_test.send(()).unwrap();
        let mut want = messages::key_event(true, 0x61).to_vec();
        want.extend_from_slice(&messages::pointer_event(1, 63, 31));
        want.extend_from_slice(&messages::key_event(false, 0x61));
        want.extend_from_slice(&messages::pointer_event(0, 63, 31));
        assert_eq!(read_n(&mut s, want.len()), want);
        // Hidden: nothing more (the press below is dropped).
        assert!(drain(&mut s, 800).is_empty());
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    app.send(Command::Key {
        keysym: 0x62,
        down: true,
    });
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    from_srv.recv().unwrap();
    app.send(Command::Key {
        keysym: 0x61,
        down: true,
    });
    // Clamped to the 64 x 32 desktop.
    app.send(Command::Pointer {
        buttons: 1,
        x: 500,
        y: 500,
    });
    app.send(Command::Visible {
        shown: false,
        epoch: 0,
    });
    app.send(Command::Key {
        keysym: 0x63,
        down: true,
    });
    srv.join().unwrap();
}

/// ServerCutText (rfbproto.rst "ServerCutText": type 3, three padding bytes, a U32 length, Latin-1 text).
fn server_cut_text(text: &[u8]) -> Vec<u8> {
    let mut v = vec![3, 0, 0, 0];
    v.extend_from_slice(&(text.len() as u32).to_be_bytes());
    v.extend_from_slice(text);
    v
}

/// Clipboard text both ways (rfbproto.rst "ServerCutText", "ClientCutText"): the server's Latin-1 text reaches the
/// app cleaned and as UTF-8, only the newest of a burst; the app's text reaches the server as ClientCutText before the
/// key queued after it.
#[test]
fn clipboard_text_both_ways_with_the_clipboard_on() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        none_38(&mut s, 64, 32);
        read_n(&mut s, 10);
        s.write_all(&raw_update(0, 0, 1, 1, [7, 7, 7, 0])).unwrap();
        read_n(&mut s, 10);
        let mut burst = server_cut_text(b"older");
        burst.extend(server_cut_text(b"caf\xe9\r\nline\x1b[2J\x00after"));
        s.write_all(&burst).unwrap();
        to_test.send(()).unwrap();
        let mut want = vec![6, 0, 0, 0, 0, 0, 0, 9];
        want.extend_from_slice(b"pasted\xe9\n\n");
        want.extend_from_slice(&messages::key_event(true, 0x76));
        want.extend_from_slice(&messages::key_event(false, 0x76));
        assert_eq!(read_n(&mut s, want.len()), want);
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    from_srv.recv().unwrap();
    match app.event("CutText", |e| matches!(e, Event::CutText(_))) {
        Event::CutText(t) => assert_eq!(t.as_str(), "caf\u{e9}\nline[2J"),
        _ => unreachable!(),
    }
    app.send(classic_text("pasted\u{e9}\r\n\r"));
    app.send(Command::Key {
        keysym: 0x76,
        down: true,
    });
    app.send(Command::Key {
        keysym: 0x76,
        down: false,
    });
    srv.join().unwrap();
    // The burst's first text never reached the app: latest wins.
    assert_eq!(
        app.seen
            .iter()
            .filter(|u| matches!(u, Update::Event(Event::CutText(_))))
            .count(),
        1
    );
}

/// Blocking test 3 through the helper: with the clipboard off, server text is drained and only counted, and text from
/// the app is never written. The extended clipboard is not asked for (blocking test 19 of the extended clipboard):
/// SetEncodings is the list without it.
#[test]
fn with_the_clipboard_off_server_text_is_counted_and_nothing_is_sent() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        none_38_then(&mut s, 64, 32, &after_init_with(&ENCODINGS));
        read_n(&mut s, 10);
        s.write_all(&raw_update(0, 0, 1, 1, [7, 7, 7, 0])).unwrap();
        read_n(&mut s, 10);
        s.write_all(&server_cut_text(b"secret")).unwrap();
        to_test.send(()).unwrap();
        // The key arrives, the text never does.
        let want = messages::key_event(true, 0x76);
        assert_eq!(read_n(&mut s, want.len()), want);
    });
    assert!(!ENCODINGS.contains(&messages::encoding::EXTENDED_CLIPBOARD));
    assert_eq!(
        ENCODINGS_WITH_CLIPBOARD.last(),
        Some(&messages::encoding::EXTENDED_CLIPBOARD)
    );
    let mut app = App::start(Request {
        clipboard: ClipboardMode::Off,
        ..request(port, allowed::ALL, None)
    });
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    from_srv.recv().unwrap();
    app.event("CutTextDropped", |e| {
        matches!(e, Event::CutTextDropped { count: 1, bytes: 6 })
    });
    app.send(classic_text("pasted"));
    app.send(Command::Key {
        keysym: 0x76,
        down: true,
    });
    srv.join().unwrap();
    assert!(
        !app.seen
            .iter()
            .any(|u| matches!(u, Update::Event(Event::CutText(_))))
    );
}

/// The app's text on the classic wire (as the view sends it on a server without the extended clipboard).
fn classic_text(t: &str) -> Command {
    let Outgoing::Send { text, .. } = local_text(t) else {
        panic!("{t:?}")
    };
    Command::CutText {
        wire: Wire::Classic,
        text,
    }
}

fn extended_text(t: &str) -> Command {
    let Outgoing::Send { text, .. } = local_text(t) else {
        panic!("{t:?}")
    };
    Command::CutText {
        wire: Wire::Extended,
        text,
    }
}

// ---- The extended clipboard (docs/protocols/rfb-extended-clipboard.md; rfbproto.rst "Extended Clipboard
// Pseudo-encoding") ----

/// A server message of the extended clipboard: ServerCutText with the negative length of flags and payload.
fn server_ext(flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = vec![3, 0, 0, 0];
    let n = 4 + payload.len() as i32;
    v.extend_from_slice(&(-n).to_be_bytes());
    v.extend_from_slice(&flags.to_be_bytes());
    v.extend_from_slice(payload);
    v
}

/// Caps: the format bits in `flags`, one size per format bit.
fn server_caps(flags: u32, sizes: &[u32]) -> Vec<u8> {
    assert_eq!((flags & x::FORMATS).count_ones() as usize, sizes.len());
    let p: Vec<u8> = sizes.iter().flat_map(|n| n.to_be_bytes()).collect();
    server_ext(x::CAPS | flags, &p)
}

/// `data` as one zlib stream of stored blocks.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut v = vec![0x78, 0x01];
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        v.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    while let Some(c) = chunks.next() {
        v.push(u8::from(chunks.peek().is_none()));
        let n = c.len() as u16;
        v.extend_from_slice(&n.to_le_bytes());
        v.extend_from_slice(&(!n).to_le_bytes());
        v.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + u32::from(x)) % 65521;
        b = (b + a) % 65521;
    }
    v.extend_from_slice(&((b << 16) | a).to_be_bytes());
    v
}

/// A provide of the text format alone: the size (with the NUL, as servers send it), the text and the NUL.
fn server_provide_text(text: &[u8]) -> Vec<u8> {
    let mut inner = ((text.len() + 1) as u32).to_be_bytes().to_vec();
    inner.extend_from_slice(text);
    inner.push(0);
    server_ext(x::PROVIDE | x::TEXT, &zlib_stored(&inner))
}

/// What the helper writes for the app's text by a provide.
fn client_provide(text: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(ext_clipboard_provide_len(text.as_bytes()).unwrap());
    assert!(ext_clipboard_provide(text.as_bytes(), &mut v));
    v
}

/// What the server reads after a key the app sent as a marker: nothing came before it.
fn key_marker(s: &mut TcpStream, keysym: u32) {
    let want = messages::key_event(true, keysym);
    assert_eq!(
        read_n(s, want.len()),
        want,
        "only the marker key {keysym:#x}"
    );
}

fn marker(app: &App, keysym: u32) {
    app.send(Command::Key { keysym, down: true });
}

/// A connected, shown session past its first picture, with the server's incremental request read (it is paced: the
/// app waits for the server's word before its commands).
fn first_picture(s: &mut TcpStream) {
    none_38(s, 64, 32);
    read_n(s, 10);
    s.write_all(&raw_update(0, 0, 1, 1, [7, 7, 7, 0])).unwrap();
    read_n(s, 10);
}

/// Blocking tests 17 and 22 (before caps): with no caps from the server, nothing of the extended clipboard is
/// written: extended text and a request from the app are dropped, classic text goes out as ClientCutText.
#[test]
fn without_caps_nothing_extended_is_written() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        first_picture(&mut s);
        to_test.send(()).unwrap();
        key_marker(&mut s, 0x61);
        let mut want = vec![6, 0, 0, 0, 0, 0, 0, 3];
        want.extend_from_slice(b"caf");
        want.extend_from_slice(&messages::key_event(true, 0x62));
        assert_eq!(read_n(&mut s, want.len()), want);
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    // After the paced incremental request, so the server reads only what follows.
    from_srv.recv().unwrap();
    app.send(extended_text("я"));
    app.send(Command::ClipRequest);
    marker(&app, 0x61);
    app.send(classic_text("caf"));
    marker(&app, 0x62);
    srv.join().unwrap();
    assert!(
        !app.seen
            .iter()
            .any(|u| matches!(u, Update::Event(Event::ClipboardCaps(_)))),
        "{:?}",
        app.seen
    );
}

/// Blocking test 18: the first caps get our caps back, byte for byte, and are reported; a second caps gets nothing
/// and no report. Text within the server's size goes as a provide.
#[test]
fn caps_get_one_reply_and_a_second_gets_none() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        first_picture(&mut s);
        let caps = server_caps(
            x::TEXT | x::HTML | x::REQUEST | x::NOTIFY | x::PROVIDE | x::PEEK,
            &[1000, 5000],
        );
        s.write_all(&caps).unwrap();
        assert_eq!(read_n(&mut s, 16), ext_clipboard_caps(), "our caps");
        s.write_all(&caps).unwrap();
        to_test.send(()).unwrap();
        // Nothing for the second; then the text by a provide (CR LF line ends), then the marker.
        let mut want = client_provide("я\n");
        want.extend_from_slice(&messages::key_event(true, 0x61));
        assert_eq!(read_n(&mut s, want.len()), want);
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    app.event("ClipboardCaps", |e| {
        *e == Event::ClipboardCaps(ServerCaps {
            flags: ServerCaps::ALL,
            direct_max: 1000,
        })
    });
    from_srv.recv().unwrap();
    // Let the second caps arrive before the text, so a reply to it would come first.
    std::thread::sleep(Duration::from_millis(300));
    app.send(extended_text("я\r\n"));
    marker(&app, 0x61);
    srv.join().unwrap();
    assert_eq!(
        app.seen
            .iter()
            .filter(|u| matches!(u, Update::Event(Event::ClipboardCaps(_))))
            .count(),
        1
    );
}

/// Blocking tests 20 and 21: text over the server's size goes by notify before the key after it; requests the helper
/// cannot answer (no offer, no text bit, a second) write nothing; one request within 10 s gets the provide.
#[test]
fn the_notify_path_answers_one_request_with_text() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        first_picture(&mut s);
        s.write_all(&server_caps(
            x::TEXT | x::REQUEST | x::NOTIFY | x::PROVIDE,
            &[0],
        ))
        .unwrap();
        assert_eq!(read_n(&mut s, 16), ext_clipboard_caps());
        // A request before any offer.
        s.write_all(&server_ext(x::REQUEST | x::TEXT, &[])).unwrap();
        to_test.send(()).unwrap();
        key_marker(&mut s, 0x61);
        // The paste: the notify, then its key.
        let mut want = ext_clipboard_notify(true).to_vec();
        want.extend_from_slice(&messages::key_event(true, 0x76));
        assert_eq!(read_n(&mut s, want.len()), want);
        // A request without the text bit, then one with it, then a second.
        s.write_all(&server_ext(x::REQUEST | x::HTML, &[])).unwrap();
        s.write_all(&server_ext(x::REQUEST | x::TEXT, &[])).unwrap();
        assert_eq!(
            read_n(&mut s, client_provide("Привет\n").len()),
            client_provide("Привет\n")
        );
        s.write_all(&server_ext(x::REQUEST | x::TEXT, &[])).unwrap();
        to_test.send(()).unwrap();
        key_marker(&mut s, 0x62);
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    app.event("ClipboardCaps", |e| matches!(e, Event::ClipboardCaps(_)));
    from_srv.recv().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    marker(&app, 0x61);
    app.send(extended_text("Привет\n"));
    app.send(Command::Key {
        keysym: 0x76,
        down: true,
    });
    from_srv.recv().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    marker(&app, 0x62);
    srv.join().unwrap();
    assert!(
        !app.seen
            .iter()
            .any(|u| matches!(u, Update::Event(Event::ClipOfferLapsed))),
        "{:?}",
        app.seen
    );
}

/// Blocking test 21: an offer nobody asked for is withdrawn at 10 s (a notify with no formats) and reported; server
/// news wipes an offer, and a hide withdraws and reports it at once, so a request after either gets nothing.
#[test]
fn an_offer_lapses_at_10_s_and_hide_or_server_news_wipe_it() {
    let (to_srv, from_test) = channel::<()>();
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        first_picture(&mut s);
        s.write_all(&server_caps(
            x::TEXT | x::REQUEST | x::NOTIFY | x::PROVIDE,
            &[0],
        ))
        .unwrap();
        assert_eq!(read_n(&mut s, 16), ext_clipboard_caps());
        to_test.send(()).unwrap();
        // 1. Unasked: the retraction at 10 s.
        assert_eq!(read_n(&mut s, 12), ext_clipboard_notify(true));
        let at = Instant::now();
        assert_eq!(read_n(&mut s, 12), ext_clipboard_notify(false));
        let waited = at.elapsed();
        assert!(
            waited >= Duration::from_millis(9_500) && waited < Duration::from_secs(15),
            "{waited:?}"
        );
        to_test.send(()).unwrap();
        // 2. Server news after the offer.
        assert_eq!(read_n(&mut s, 12), ext_clipboard_notify(true));
        s.write_all(&server_cut_text(b"theirs")).unwrap();
        to_test.send(()).unwrap();
        from_test.recv().unwrap(); // the app saw the news
        s.write_all(&server_ext(x::REQUEST | x::TEXT, &[])).unwrap();
        to_test.send(()).unwrap();
        // Pressed and released, so the hide below has no key to release.
        let mut want = messages::key_event(true, 0x61).to_vec();
        want.extend_from_slice(&messages::key_event(false, 0x61));
        assert_eq!(read_n(&mut s, want.len()), want, "only the marker key");
        // 3. A hide after the offer: withdrawn at once, then a request gets nothing.
        assert_eq!(read_n(&mut s, 12), ext_clipboard_notify(true));
        to_test.send(()).unwrap();
        let at = Instant::now();
        assert_eq!(
            read_n(&mut s, 12),
            ext_clipboard_notify(false),
            "the hide withdraws the offer"
        );
        assert!(at.elapsed() < Duration::from_secs(5), "{:?}", at.elapsed());
        from_test.recv().unwrap(); // hidden
        s.write_all(&server_ext(x::REQUEST | x::TEXT, &[])).unwrap();
        assert!(
            drain(&mut s, 1_500).is_empty(),
            "a request after the hide got an answer"
        );
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    from_srv.recv().unwrap();
    app.event("ClipboardCaps", |e| matches!(e, Event::ClipboardCaps(_)));
    app.send(extended_text("one"));
    from_srv.recv().unwrap();
    app.event("ClipOfferLapsed", |e| matches!(e, Event::ClipOfferLapsed));
    app.send(extended_text("two"));
    from_srv.recv().unwrap();
    app.event("the server's text", |e| matches!(e, Event::CutText(_)));
    to_srv.send(()).unwrap();
    from_srv.recv().unwrap();
    std::thread::sleep(Duration::from_millis(300));
    marker(&app, 0x61);
    app.send(Command::Key {
        keysym: 0x61,
        down: false,
    });
    app.send(extended_text("three"));
    from_srv.recv().unwrap();
    app.send(Command::Visible {
        shown: false,
        epoch: 0,
    });
    app.next("the hide's ClipOfferLapsed", |u| {
        matches!(u, Update::Event(Event::ClipOfferLapsed))
    });
    to_srv.send(()).unwrap();
    srv.join().unwrap();
    assert_eq!(
        app.seen
            .iter()
            .filter(|u| matches!(u, Update::Event(Event::ClipOfferLapsed)))
            .count(),
        2,
        "the lapse and the hide"
    );
}

/// Blocking test 22: the app's request is written only after a notify with text from a server that takes requests,
/// once; the answer reaches the app as text.
#[test]
fn a_request_goes_only_after_the_server_said_it_holds_text() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        first_picture(&mut s);
        s.write_all(&server_caps(
            x::TEXT | x::REQUEST | x::NOTIFY | x::PROVIDE,
            &[0],
        ))
        .unwrap();
        assert_eq!(read_n(&mut s, 16), ext_clipboard_caps());
        to_test.send(()).unwrap();
        key_marker(&mut s, 0x61); // a request with no news wrote nothing
        s.write_all(&server_ext(x::NOTIFY, &[])).unwrap();
        to_test.send(()).unwrap();
        key_marker(&mut s, 0x62); // nor after news without text
        s.write_all(&server_ext(x::NOTIFY | x::TEXT, &[])).unwrap();
        assert_eq!(read_n(&mut s, 12), ext_clipboard_request());
        to_test.send(()).unwrap();
        key_marker(&mut s, 0x63); // a second request wrote nothing
        s.write_all(&server_provide_text("日本語 🙂\r\nok".as_bytes()))
            .unwrap();
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    from_srv.recv().unwrap();
    app.send(Command::ClipRequest);
    marker(&app, 0x61);
    from_srv.recv().unwrap();
    app.event("no text", |e| {
        *e == Event::RemoteClipboard(RemoteClip::NoText)
    });
    app.send(Command::ClipRequest);
    marker(&app, 0x62);
    app.event("available", |e| {
        *e == Event::RemoteClipboard(RemoteClip::Available)
    });
    app.send(Command::ClipRequest);
    from_srv.recv().unwrap();
    app.send(Command::ClipRequest);
    marker(&app, 0x63);
    match app.event("the text", |e| matches!(e, Event::CutText(_))) {
        Event::CutText(t) => assert_eq!(t.as_str(), "日本語 🙂\nok"),
        _ => unreachable!(),
    }
    srv.join().unwrap();
}

/// Blocking test 23: every server clipboard change without text this tab can take is `RemoteClipboard(NoText)`
/// (a provide too large is `TooLarge`), each in its own turn; none of them is text.
#[test]
fn every_change_without_text_is_reported_as_no_text() {
    let mut big = ((1u32 << 20) + 2).to_be_bytes().to_vec();
    big.extend_from_slice(b"abc");
    let mut zero = 0u32.to_be_bytes().to_vec();
    zero.extend_from_slice(b"abc");
    let html = {
        let mut v = 8u32.to_be_bytes().to_vec();
        v.extend_from_slice(b"<b>x</b>");
        v
    };
    let rows: Vec<(&str, Vec<u8>, RemoteClip)> = vec![
        ("classic, empty", server_cut_text(b""), RemoteClip::NoText),
        (
            "classic, cleaned to empty",
            server_cut_text(b"\x1b\x07"),
            RemoteClip::NoText,
        ),
        (
            "notify without text",
            server_ext(x::NOTIFY | x::HTML, &[]),
            RemoteClip::NoText,
        ),
        (
            "provide without text",
            server_ext(x::PROVIDE | x::HTML, &zlib_stored(&html)),
            RemoteClip::NoText,
        ),
        (
            "provide, invalid UTF-8",
            server_provide_text(b"ab\xff\xfe"),
            RemoteClip::NoText,
        ),
        (
            "provide, size 0",
            server_ext(x::PROVIDE | x::TEXT, &zlib_stored(&zero)),
            RemoteClip::NoText,
        ),
        (
            "provide, cleaned to empty",
            server_provide_text(b"\x1b\x07"),
            RemoteClip::NoText,
        ),
        (
            "provide, too large",
            server_ext(x::PROVIDE | x::TEXT, &zlib_stored(&big)),
            RemoteClip::TooLarge,
        ),
    ];
    for (caps, notify_text) in [
        (x::TEXT | x::REQUEST | x::NOTIFY | x::PROVIDE, None),
        // Notify with text, from a server that does not take requests.
        (
            x::TEXT | x::NOTIFY | x::PROVIDE,
            Some(server_ext(x::NOTIFY | x::TEXT, &[])),
        ),
    ] {
        let rows: Vec<(&str, Vec<u8>, RemoteClip)> = match notify_text {
            Some(m) => vec![("notify with text, no requests", m, RemoteClip::NoText)],
            None => rows.clone(),
        };
        let script: Vec<Vec<u8>> = rows.iter().map(|r| r.1.clone()).collect();
        let (to_srv, from_test) = channel::<()>();
        let (port, srv) = server(move |mut s| {
            first_picture(&mut s);
            s.write_all(&server_caps(caps, &[0])).unwrap();
            assert_eq!(read_n(&mut s, 16), ext_clipboard_caps());
            for m in script {
                // One at a time, so each change is a news item of its own.
                s.write_all(&m).unwrap();
                from_test.recv().unwrap();
            }
            // The session is still whole after every row.
            s.write_all(&server_cut_text(b"end")).unwrap();
            from_test.recv().unwrap();
        });
        let mut app = App::start(request(port, allowed::ALL, None));
        connect_none(&mut app);
        app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
        app.event("ClipboardCaps", |e| matches!(e, Event::ClipboardCaps(_)));
        for (what, _, want) in &rows {
            match app.event(what, |e| {
                matches!(e, Event::RemoteClipboard(_) | Event::CutText(_))
            }) {
                Event::RemoteClipboard(got) => assert_eq!(got, want, "{what}"),
                e => panic!("{what}: {e:?}"),
            }
            to_srv.send(()).unwrap();
        }
        match app.event("the last text", |e| matches!(e, Event::CutText(_))) {
            Event::CutText(t) => assert_eq!(t.as_str(), "end"),
            _ => unreachable!(),
        }
        to_srv.send(()).unwrap();
        srv.join().unwrap();
    }
}

#[test]
fn a_resize_inside_an_update_is_reported_and_the_next_request_is_full() {
    let (port, srv) = server(|mut s| {
        none_38(&mut s, 64, 32);
        read_n(&mut s, 10);
        // DesktopSize to 100 x 50, then a rect checked against the new size.
        let mut v = vec![0, 0, 0, 2];
        for n in [0u16, 0, 100, 50] {
            v.extend_from_slice(&n.to_be_bytes());
        }
        v.extend_from_slice(&(-223i32).to_be_bytes());
        v.extend_from_slice(&raw_update(90, 40, 2, 2, [5, 5, 5, 0])[4..]);
        s.write_all(&v).unwrap();
        assert_eq!(
            read_n(&mut s, 10),
            messages::update_request(false, 0, 0, 100, 50)
        );
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    app.event("Resize", |e| {
        matches!(
            e,
            Event::Resize {
                width: 100,
                height: 50
            }
        )
    });
    app.picture("the rect after the resize", |fb| {
        fb.width() == 100 && pixel(fb, 91, 41) == [5, 5, 5, 255]
    });
    srv.join().unwrap();
}

#[test]
fn a_server_close_after_connected_is_reported_as_closed() {
    let (port, srv) = server(|mut s| {
        none_38(&mut s, 64, 32);
        read_n(&mut s, 10);
    });
    let mut app = App::start(request(port, allowed::ALL, None));
    connect_none(&mut app);
    srv.join().unwrap();
    app.event("Closed", |e| {
        matches!(
            e,
            Event::Closed {
                reason: CloseReason::Server
            }
        )
    });
}

// ---- Relayed (the app relays the server's bytes, as for an `ssh -W` tunnel) ----

/// A reader that hands out at most `max` bytes per read, varying (split invariance through the relay).
struct Dribble<R> {
    inner: R,
    max: usize,
    turn: usize,
}

impl<R: Read> Read for Dribble<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.turn += 1;
        let n = b.len().min(1 + self.turn % self.max);
        self.inner.read(&mut b[..n])
    }
}

fn relayed_request(allowed: u32, pin: Option<[u8; 32]>) -> Request {
    Request {
        transport: Transport::Relay,
        host: String::new(),
        port: 0,
        ..request(1, allowed, pin)
    }
}

/// The helper relayed to the fake server on `port` by two pump threads, as the app does with ssh's stdio; reads
/// from the server come in pieces of at most `split` bytes. Returns the app and the relay.
fn relayed(port: u16, req: Request, split: usize) -> (App, myxterm_remote_display::relay::Relay) {
    let (tx, wake) = channel();
    let (client, relay) = Client::spawn_relayed(
        Path::new(ENGINE),
        req,
        Box::new(move || {
            let _ = tx.send(());
        }),
    )
    .expect("spawn engine");
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    {
        let (relay, s) = (relay.clone(), s.try_clone().unwrap());
        std::thread::spawn(move || {
            relay.pump_out(Dribble {
                inner: s,
                max: split,
                turn: 0,
            })
        });
    }
    {
        let relay = relay.clone();
        std::thread::spawn(move || {
            let _ = relay.pump_in(&s);
            let _ = s.shutdown(std::net::Shutdown::Write);
        });
    }
    (
        App {
            client,
            wake,
            seen: Vec::new(),
            at: 0,
        },
        relay,
    )
}

/// Review VNC-TUNNEL-R1 M1: the same bytes as a direct connection, whatever the split, and the helper's wire frames
/// never reach the app's event queue.
#[test]
fn a_relayed_session_sends_exactly_the_direct_bytes_whatever_the_split() {
    for split in [1, 7, 16 << 10] {
        let (port, srv) = server(|mut s| {
            none_38(&mut s, 64, 32);
            assert_eq!(
                read_n(&mut s, 10),
                messages::update_request(false, 0, 0, 64, 32)
            );
            s.write_all(&raw_update(1, 2, 2, 1, [10, 20, 30, 0]))
                .unwrap();
            assert_eq!(
                read_n(&mut s, 10),
                messages::update_request(true, 0, 0, 64, 32)
            );
        });
        let (mut app, relay) = relayed(port, relayed_request(allowed::ALL, None), split);
        assert_eq!(app.go(), (8, 1));
        app.event("Connected", |e| matches!(e, Event::Connected { .. }));
        app.picture("the first picture", |fb| {
            pixel(fb, 2, 2) == [10, 20, 30, 255]
        });
        srv.join().unwrap();
        assert!(relay.first_byte());
        assert!(
            !app.seen
                .iter()
                .any(|u| matches!(u, Update::Event(Event::Wire(_) | Event::WireAck { .. }))),
            "split {split}: {:?}",
            app.seen
        );
    }
}

/// TLS runs over the relay as over a socket: the certificate is checked against the session's name.
#[test]
fn tls_runs_through_the_relay() {
    let cert = self_signed();
    let fp = myxterm_tlstrust::sha256_fingerprint(&cert.der);
    let (port, srv) = server(move |mut s| {
        vencrypt(&mut s, 261, &[]);
        let mut conn = tls_server(&cert);
        let mut t = rustls::Stream::new(&mut conn, &mut s);
        let challenge = [9u8; 16];
        t.write_all(&challenge).unwrap();
        assert_eq!(
            read_n(&mut t, 16),
            myxterm_rfb::vncauth::response(b"pw", &challenge)
        );
        t.write_all(&[0, 0, 0, 0]).unwrap();
        assert_eq!(read_n(&mut t, 1), [1]);
        t.write_all(&server_init(1024, 768, b"tls desk")).unwrap();
        assert_eq!(read_n(&mut t, after_init().len()), after_init());
    });
    let (mut app, _relay) = relayed(port, relayed_request(allowed::X509_VNC, Some(fp)), 5);
    assert_eq!(app.go(), (8, 19));
    match app.event("TlsVerified", |e| matches!(e, Event::TlsVerified { .. })) {
        Event::TlsVerified { sha256 } => assert_eq!(*sha256, fp),
        _ => unreachable!(),
    }
    let n = app.password_nonce(CredentialKind::Password);
    app.send(Command::Credentials {
        nonce: n,
        user: None,
        password: secret("pw"),
    });
    match app.event("Connected", |e| matches!(e, Event::Connected { .. })) {
        Event::Connected { tls, auth, .. } => assert_eq!((*tls, *auth), (true, Auth::X509Vnc)),
        _ => unreachable!(),
    }
    srv.join().unwrap();
}

/// Review VNC-TUNNEL-R1 M1: a relayed wire that ends during the handshake is "closed before connected", never a
/// network failure.
#[test]
fn a_relay_that_ends_in_the_handshake_is_closed_before_connected() {
    let (port, srv) = server(|mut s| {
        s.write_all(b"RFB 003.008\n").unwrap();
        assert_eq!(read_n(&mut s, 12), b"RFB 003.008\n");
    });
    let (mut app, relay) = relayed(port, relayed_request(allowed::ALL, None), 64);
    srv.join().unwrap();
    // ssh's stdout ended after a byte and the app found it clean.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !relay.end() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let (_, kind, _, _) = app.failure();
    assert_eq!(kind, FailKind::ClosedBeforeConnected);
}

/// Review VNC-TUNNEL-R1 M6: at a disconnect the app keeps relaying until the helper's output ends, then closes
/// ssh's stdin: a key held at the disconnect reaches the server as its key-up before the end of the stream.
#[test]
fn a_key_held_at_disconnect_reaches_the_server_as_a_key_up_before_the_end() {
    let (to_test, from_srv) = channel::<()>();
    let (port, srv) = server(move |mut s| {
        none_38(&mut s, 64, 32);
        read_n(&mut s, 10);
        s.write_all(&raw_update(0, 0, 1, 1, [7, 7, 7, 0])).unwrap();
        read_n(&mut s, 10);
        to_test.send(()).unwrap();
        assert_eq!(read_n(&mut s, 8), messages::key_event(true, 0x61));
        let mut rest = Vec::new();
        s.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, messages::key_event(false, 0x61), "key-up, then EOF");
    });
    let (mut app, relay) = relayed(port, relayed_request(allowed::ALL, None), 4096);
    connect_none(&mut app);
    app.picture("the first picture", |fb| pixel(fb, 0, 0) == [7, 7, 7, 255]);
    from_srv.recv().unwrap();
    app.send(Command::Key {
        keysym: 0x61,
        down: true,
    });
    std::thread::sleep(Duration::from_millis(200));
    // The app's disconnect order: the helper first, then ssh's stdin once its output ended (at most 2 s).
    app.client.disconnect();
    assert!(relay.wait_helper_gone(Duration::from_secs(5)));
    relay.close_in();
    srv.join().unwrap();
}
