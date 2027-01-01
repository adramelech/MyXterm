//! MyXterm's VNC helper process, one per VNC tab (PROTO-004, ADR-0014 point 15). The only process that parses VNC
//! server bytes: the RFB core (`myxterm-rfb`) runs here and nowhere else.
//!
//! - Lifetime by `myxterm-helper`: started only by the app, core dumps off, a panic ends the process, the stdin
//!   thread's exit sequence. Memory ceiling by `myxterm-alloc-cap`.
//! - One tokio current-thread runtime and one `select!` loop per stage over the socket, the command queue and
//!   timers; every arm is cancel-safe. The socket is read during the app's waits (Go, password): a byte there ends
//!   the connection (`UnexpectedData`), a close is reported at once.
//! - VeNCrypt's TLS uses MyXterm's verifier (`myxterm-tlstrust`): OS trust, or exactly the pinned certificate. An
//!   untrusted or changed certificate ends the attempt with not one application byte sent through TLS.
//! - After `Connected`, pull pacing (`glue::Pace`): one request outstanding while shown, none while hidden, a full
//!   request and `Refreshed` on re-show. Damage is collected per update and written as strips at its end.
//! - Input is dropped before `Connected`, while hidden and while refreshing; held keys and buttons are released on
//!   hide, `Disconnect`, the end of stdin and failures.
//! - A tunnelled session is relayed by the app (`relay`): no dial, no socket, no address; the connection is the
//!   app's wire frames with a credit window each way, and TLS runs over it as over a socket.

#![forbid(unsafe_code)]

mod glue;
mod relay;

use std::cell::RefCell;
use std::io::{self, BufWriter, Write};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use myxterm_helper::wire::Ring;
use myxterm_rfb::appledh;
use myxterm_rfb::clipboard;
use myxterm_rfb::messages;
use myxterm_rfb::update::{self, Canvas, Decoder, Limits};
use myxterm_rfb::{
    AllowedSet, Choice, Handshake, Outbound, Outer, PasswordKind, PixelFormat, Policy, Secret, Step,
};
use myxterm_tlstrust::{CertFailure, CertPin, TlsTrust, Trust};
use myxterm_vnc::proto::{
    self, Auth, ClipText, CloseReason, Command, CredentialKind, Event, FailKind, FailPhase,
    Offered, Request, Stage, Transport, VERSION, allowed, engine_error, net_error, tag, timeout_at,
    tls_error,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use glue::{Ask, Damage, Fail, Held, Pace, Resizes, Send};

/// The memory ceiling: the largest canvas (8192 x 4320, 135 MiB) plus the decoder, buffers and TLS fit well below.
const HARD_LIMIT: usize = 256 << 20;
/// Above this the session ends cleanly with `MemoryLimit`, which is what normally happens first.
const SOFT_LIMIT: usize = 224 << 20;

#[global_allocator]
static ALLOC: myxterm_alloc_cap::Capped = myxterm_alloc_cap::Capped::new(HARD_LIMIT);
const _: () = assert!(SOFT_LIMIT < HARD_LIMIT);
const _: () = assert!((proto::MAX_PIXELS as usize) * 4 + (64 << 20) < SOFT_LIMIT);

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Each handshake stage (version, negotiation, TLS, authentication result, init), not counting the app's waits.
const STAGE_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a server that refused to start TLS may take to say why; the refusal is shown either way.
const REASON_TIMEOUT: Duration = Duration::from_secs(3);
/// How long the helper waits for the app's `Go` or password (a card is on screen).
const WAIT_TIMEOUT: Duration = Duration::from_secs(300);
/// Every write to the server.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// TCP keepalive: probes after this idle time, then every [`KEEPALIVE_INTERVAL`] (kernel timers: idle costs 0 %).
const KEEPALIVE_TIME: Duration = Duration::from_secs(15);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);
/// The largest command frame: clipboard text (a Connect has two names of at most 4 KiB each; credentials are at most
/// 2 KiB; a wire frame at most 16 KiB).
const MAX_COMMAND: usize = proto::MAX_CLIPBOARD_TEXT + 16;
const _: () = assert!(MAX_COMMAND > proto::MAX_WIRE as usize);
/// Commands waiting for the loop.
const COMMAND_QUEUE: usize = 512;
/// Server bytes read at once.
const READ_BUF: usize = 64 << 10;
/// Client messages are written once this many are waiting (and at the end of every loop turn).
const WRITE_BUF: usize = 8 << 10;

fn main() {
    myxterm_helper::start("myxterm-vnc-engine");
    let (tx, rx) = mpsc::channel::<Command>(COMMAND_QUEUE);
    let gone = Arc::new(tokio::sync::Notify::new());
    let ring = Ring::new(proto::WIRE);
    {
        let gone = gone.clone();
        let ring = ring.clone();
        let mut offer = offer_to(tx);
        myxterm_helper::spawn_commands(
            MAX_COMMAND,
            Command::decode,
            |c| matches!(c, Command::Disconnect),
            // Wire frames go into the ring, never into the queue; a broken wire rule ends the helper.
            move |c| match relay::route(&ring, c) {
                Ok(Some(c)) => offer(c),
                Ok(None) => myxterm_helper::Offer::Sent,
                Err(_) => myxterm_helper::Offer::Closed,
            },
            move || gone.notify_one(),
        );
    }
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(_) => std::process::exit(myxterm_helper::exit_code::SETUP),
    };
    let sink: relay::Sink = Rc::new(RefCell::new(BufWriter::with_capacity(
        256 << 10,
        io::stdout(),
    )));
    let mut out = Out {
        w: relay::Shared(sink),
    };
    rt.block_on(async {
        tokio::select! {
            _ = run(rx, &mut out, ring) => {}
            _ = gone.notified() => {}
        }
    });
    let _ = out.w.flush();
    std::process::exit(myxterm_helper::exit_code::OK);
}

/// The stdin thread's way into the loop's queue: never blocks (myxterm_helper retries a full queue, then gives the
/// session up).
fn offer_to(tx: mpsc::Sender<Command>) -> impl FnMut(Command) -> myxterm_helper::Offer<Command> {
    move |c| match tx.try_send(c) {
        Ok(()) => myxterm_helper::Offer::Sent,
        Err(mpsc::error::TrySendError::Full(c)) => myxterm_helper::Offer::Full(c),
        Err(mpsc::error::TrySendError::Closed(_)) => myxterm_helper::Offer::Closed,
    }
}

/// Events and strips to the app (blocking writes: a slow app slows the server down, which is the backpressure).
struct Out {
    w: relay::Shared,
}

impl Out {
    fn event(&mut self, e: &Event) {
        let _ = self.w.write_all(&e.encode());
    }

    /// A small event written without allocating (the connected loop's events).
    fn small(&mut self, tag: u8, payload: &[u8]) {
        let mut b = [0u8; 32];
        let n = payload.len().min(27);
        let len = u32::try_from(n.saturating_add(1)).unwrap_or(1);
        b[..4].copy_from_slice(&len.to_le_bytes());
        b[4] = tag;
        b[5..5 + n].copy_from_slice(&payload[..n]);
        let _ = self.w.write_all(&b[..5 + n]);
    }

    fn fail(&mut self, f: Fail, detail: &[u8]) {
        let _ = self
            .w
            .write_all(&proto::failed_frame(f.phase, f.kind, f.numbers, detail));
        let _ = self.w.flush();
    }

    fn flush(&mut self) {
        let _ = self.w.flush();
    }
}

/// How a connection ended.
enum End {
    /// Report this failure (with the server's text where the kind carries one).
    Fail(Fail, Vec<u8>),
    /// Nothing more to report: the app disconnected or went away, the certificate verdict was sent, or the server
    /// closed a connected session (already reported).
    Quiet,
}

impl From<Fail> for End {
    fn from(f: Fail) -> End {
        End::Fail(f, Vec::new())
    }
}

fn engine(phase: FailPhase, code: u32) -> End {
    Fail::new(phase, FailKind::Engine, &[code]).into()
}

async fn run(mut rx: mpsc::Receiver<Command>, out: &mut Out, ring: Arc<Ring>) {
    match rx.recv().await {
        Some(Command::Hello) => {
            out.event(&Event::HelloAck { version: VERSION });
            out.flush();
        }
        _ => return,
    }
    let req = match rx.recv().await {
        Some(Command::Connect(r)) => *r,
        _ => return,
    };
    // `Command::decode` already refused a request outside the caps; checked again so this function stands alone.
    if req.check().is_err() {
        if let End::Fail(f, _) = engine(FailPhase::Engine, engine_error::BAD_REQUEST) {
            out.fail(f, &[]);
        }
        return;
    }
    let mut pace = Pace::new();
    let live = match connect(&req, &mut rx, out, &mut pace, ring).await {
        Ok(live) => live,
        Err(End::Fail(f, detail)) => return out.fail(f, &detail),
        Err(End::Quiet) => return out.flush(),
    };
    match session(live, &mut rx, out, &mut pace).await {
        End::Fail(f, detail) => out.fail(f, &detail),
        End::Quiet => out.flush(),
    }
}

/// The way to the server under TLS: a socket, or the app's relay.
enum Raw {
    Tcp(TcpStream),
    Relay(relay::RelayIo),
}

impl AsyncRead for Raw {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Raw::Tcp(s) => Pin::new(s).poll_read(cx, buf),
            Raw::Relay(s) => Pin::new(s).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Raw {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Raw::Tcp(s) => Pin::new(s).poll_write(cx, buf),
            Raw::Relay(s) => Pin::new(s).poll_write(cx, buf),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Raw::Tcp(s) => Pin::new(s).poll_flush(cx),
            Raw::Relay(s) => Pin::new(s).poll_flush(cx),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Raw::Tcp(s) => Pin::new(s).poll_shutdown(cx),
            Raw::Relay(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

/// The server connection: plain (a socket or the relay) until VeNCrypt's TLS switch.
enum Conn {
    Plain(Raw),
    Tls(Box<tokio_rustls::client::TlsStream<Raw>>),
    /// Only between taking the plain stream and the TLS one taking its place.
    Gone,
}

impl AsyncRead for Conn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_read(cx, buf),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_read(cx, buf),
            Conn::Gone => Poll::Ready(Err(io::ErrorKind::NotConnected.into())),
        }
    }
}

impl AsyncWrite for Conn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_write(cx, buf),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_write(cx, buf),
            Conn::Gone => Poll::Ready(Err(io::ErrorKind::NotConnected.into())),
        }
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_flush(cx),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_flush(cx),
            Conn::Gone => Poll::Ready(Ok(())),
        }
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Conn::Plain(s) => Pin::new(s).poll_shutdown(cx),
            Conn::Tls(s) => Pin::new(s.as_mut()).poll_shutdown(cx),
            Conn::Gone => Poll::Ready(Ok(())),
        }
    }
}

/// The handshake's result: the connection, the server bytes already read past it, and what the app was told.
struct Live {
    conn: Conn,
    buf: Box<[u8]>,
    pos: usize,
    len: usize,
}

fn policy(req: &Request) -> Policy {
    let mut set = AllowedSet::EMPTY;
    for (bit, c) in [
        (allowed::NONE, Choice::None),
        (allowed::VNC_AUTH, Choice::VncAuth),
        (allowed::X509_NONE, Choice::X509None),
        (allowed::X509_VNC, Choice::X509Vnc),
        (allowed::X509_PLAIN, Choice::X509Plain),
        (allowed::MAC_ACCOUNT, Choice::MacAccount),
    ] {
        if req.allowed & bit != 0 {
            set = set.with(c);
        }
    }
    Policy {
        allowed: set,
        max_width: req.max_width,
        max_height: req.max_height,
        max_pixels: req.max_pixels,
        account_first: req.account_first,
    }
}

fn net_code(e: &io::Error) -> u32 {
    match e.kind() {
        io::ErrorKind::ConnectionRefused => net_error::REFUSED,
        io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
            net_error::UNREACHABLE
        }
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe => net_error::RESET,
        io::ErrorKind::TimedOut => net_error::TIMED_OUT,
        _ => net_error::OTHER,
    }
}

/// A fresh random nonce (aws-lc-rs's CSPRNG through rustls); a failing source ends the connection.
fn new_nonce(phase: FailPhase) -> Result<u64, End> {
    myxterm_helper::nonce_from(|b| {
        rustls::crypto::aws_lc_rs::default_provider()
            .secure_random
            .fill(b)
            .map_err(|_| ())
    })
    .ok_or_else(|| engine(phase, engine_error::RANDOM))
}

/// Runs `fut` while taking the app's commands: `Disconnect` (or the end of stdin) ends quietly, `Visible` is
/// recorded, anything else is dropped (nothing is connected yet; an early answer is discarded).
async fn guarded<T>(
    fut: impl std::future::Future<Output = Result<T, End>>,
    rx: &mut mpsc::Receiver<Command>,
    pace: &mut Pace,
) -> Result<T, End> {
    tokio::pin!(fut);
    loop {
        tokio::select! {
            r = &mut fut => return r,
            c = rx.recv() => match c {
                None | Some(Command::Disconnect) => return Err(End::Quiet),
                Some(c) if myxterm_helper::superseded(false, myxterm_helper::disconnecting()) => drop(c),
                Some(Command::Visible { shown, epoch }) => {
                    pace.set_visible(shown, epoch, Instant::now().into_std());
                }
                Some(_) => {}
            },
        }
    }
}

async fn dial(req: &Request) -> Result<TcpStream, End> {
    let fail = |kind: FailKind, n: u32| End::from(Fail::new(FailPhase::Connect, kind, &[n]));
    let attempt = async {
        let addrs = tokio::net::lookup_host((req.host.as_str(), req.port))
            .await
            .map_err(|_| fail(FailKind::Network, net_error::RESOLVE))?;
        let mut last = fail(FailKind::Network, net_error::RESOLVE);
        for a in addrs {
            match TcpStream::connect(a).await {
                Ok(s) => return Ok(s),
                Err(e) => last = fail(FailKind::Network, net_code(&e)),
            }
        }
        Err(last)
    };
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, attempt)
        .await
        .map_err(|_| fail(FailKind::Timeout, timeout_at::CONNECT))??;
    let _ = tcp.set_nodelay(true);
    let ka = socket2::TcpKeepalive::new()
        .with_time(KEEPALIVE_TIME)
        .with_interval(KEEPALIVE_INTERVAL);
    let _ = socket2::SockRef::from(&tcp).set_tcp_keepalive(&ka);
    Ok(tcp)
}

/// Pipe stages are reported once each, in order.
struct Reported(Option<Stage>);

impl Reported {
    fn stage(&mut self, s: Stage, out: &mut Out) {
        if self.0.is_none_or(|old| s > old) {
            self.0 = Some(s);
            out.event(&Event::Stage(s));
            out.flush();
        }
    }

    fn code(&self) -> u32 {
        self.0.map_or(0, |s| s as u32)
    }
}

async fn write_hs(conn: &mut Conn, ob: &mut Outbound, phase: FailPhase) -> Result<(), End> {
    if ob.is_empty() {
        return Ok(());
    }
    let w = tokio::time::timeout(WRITE_TIMEOUT, conn.write_all(ob.as_slice())).await;
    ob.clear();
    match w {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(Fail::new(phase, FailKind::Network, &[net_code(&e)]).into()),
        Err(_) => Err(Fail::new(phase, FailKind::Timeout, &[timeout_at::WRITE]).into()),
    }
}

/// What the handshake hands to the session.
struct Connected {
    live: Live,
    decoder: Decoder,
    /// The canvas storage: the request's pixel cap, allocated once (resizes re-slice it).
    pixels: Vec<u8>,
    encodings: Vec<i32>,
    clip: Option<Clip>,
}

fn offered_bits(o: &myxterm_rfb::Offered) -> Offered {
    let mut b = [0u8; 32];
    for t in o.iter() {
        if let Some(byte) = b.get_mut(usize::from(t / 8)) {
            *byte |= 1 << (t % 8);
        }
    }
    Offered(b)
}

fn hs_end(hs: &Handshake, e: myxterm_rfb::Error) -> End {
    let f = glue::handshake_fail(e, hs.stage());
    let detail = if f.kind.has_detail() {
        hs.reason().to_vec()
    } else {
        Vec::new()
    };
    End::Fail(f, detail)
}

fn closed(hs: &Handshake, reported: &Reported) -> End {
    Fail::new(
        glue::phase(hs.stage()),
        FailKind::ClosedBeforeConnected,
        &[reported.code()],
    )
    .into()
}

async fn sleep_until(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

/// Reads server bytes during the handshake (`NeedMore`), taking commands meanwhile.
async fn read_hs(
    conn: &mut Conn,
    buf: &mut [u8],
    deadline: Instant,
    rx: &mut mpsc::Receiver<Command>,
    pace: &mut Pace,
    hs: &Handshake,
    reported: &Reported,
) -> Result<usize, End> {
    let phase = glue::phase(hs.stage());
    // Review F2: while a 3.3 server below the policy owes its answer, a close, read error or timeout is the policy
    // failure, never a network one: a close must not hide a downgrade. The same after a refused VeNCrypt subtype.
    let cut_off = || hs.cut_off().map(|e| hs_end(hs, e));
    loop {
        tokio::select! {
            r = conn.read(buf) => return match r {
                Ok(0) => Err(cut_off().unwrap_or_else(|| closed(hs, reported))),
                Ok(n) => Ok(n),
                Err(e) => Err(cut_off().unwrap_or_else(|| Fail::new(phase, FailKind::Network, &[net_code(&e)]).into())),
            },
            c = rx.recv() => match c {
                None | Some(Command::Disconnect) => return Err(End::Quiet),
                Some(c) if myxterm_helper::superseded(false, myxterm_helper::disconnecting()) => drop(c),
                Some(Command::Visible { shown, epoch }) => {
                    pace.set_visible(shown, epoch, Instant::now().into_std());
                }
                Some(_) => {}
            },
            _ = tokio::time::sleep_until(deadline) => {
                return Err(cut_off().unwrap_or_else(|| {
                    Fail::new(phase, FailKind::Timeout, &[glue::timeout_code(hs.stage())]).into()
                }));
            }
        }
    }
}

/// What the helper waits for from the app.
#[derive(Clone, Copy)]
enum Wait {
    Go(u64),
    Password(u64),
}

/// Waits for the app's `Go` or credentials (with the nonce the helper sent), reading the socket meanwhile: a server
/// byte is `UnexpectedData`, a close is reported at once. A command with another nonce ends the connection.
async fn wait_app(
    conn: &mut Conn,
    buf: &mut [u8],
    hs: &mut Handshake,
    rx: &mut mpsc::Receiver<Command>,
    pace: &mut Pace,
    want: Wait,
    reported: &Reported,
) -> Result<Command, End> {
    let (phase, code) = match want {
        Wait::Go(_) => (FailPhase::Negotiate, timeout_at::GO_WAIT),
        Wait::Password(_) => (FailPhase::Auth, timeout_at::PASSWORD_WAIT),
    };
    let deadline = Instant::now() + WAIT_TIMEOUT;
    loop {
        tokio::select! {
            c = rx.recv() => match c {
                None | Some(Command::Disconnect) => return Err(End::Quiet),
                Some(c) if myxterm_helper::superseded(false, myxterm_helper::disconnecting()) => drop(c),
                Some(Command::Visible { shown, epoch }) => {
                    pace.set_visible(shown, epoch, Instant::now().into_std());
                }
                Some(c @ Command::Go { nonce }) if matches!(want, Wait::Go(_)) => {
                    return if matches!(want, Wait::Go(n) if n == nonce) {
                        Ok(c)
                    } else {
                        Err(engine(phase, engine_error::NONCE))
                    };
                }
                Some(c @ Command::Credentials { nonce, .. }) if matches!(want, Wait::Password(_)) => {
                    return if matches!(want, Wait::Password(n) if n == nonce) {
                        Ok(c)
                    } else {
                        Err(engine(phase, engine_error::NONCE))
                    };
                }
                // Input, an early answer, a stray Go: dropped (credentials are wiped on drop).
                Some(_) => {}
            },
            r = conn.read(buf) => return match r {
                Ok(0) => Err(closed(hs, reported)),
                Ok(n) => {
                    let got = buf.get(..n).unwrap_or(&[]);
                    Err(match hs.receive(got) {
                        Err(e) => hs_end(hs, e),
                        Ok(_) => engine(phase, engine_error::OTHER),
                    })
                }
                Err(e) => Err(Fail::new(phase, FailKind::Network, &[net_code(&e)]).into()),
            },
            _ = tokio::time::sleep_until(deadline) => {
                return Err(Fail::new(phase, FailKind::Timeout, &[code]).into());
            }
        }
    }
}

/// VeNCrypt's TLS switch with MyXterm's verifier. An untrusted or changed certificate is reported and ends the
/// attempt: not one application byte goes through TLS.
async fn tls(conn: Conn, req: &Request, out: &mut Out) -> Result<Conn, End> {
    let tls_fail = |code: u32| End::from(Fail::new(FailPhase::Tls, FailKind::Tls, &[code]));
    let Conn::Plain(raw) = conn else {
        return Err(engine(FailPhase::Tls, engine_error::OTHER));
    };
    let trust = TlsTrust::new(&req.tls_name, &Trust::Platform, req.pin.map(CertPin))
        .map_err(|_| tls_fail(tls_error::NAME))?;
    let connector = tokio_rustls::TlsConnector::from(trust.config.clone());
    match tokio::time::timeout(STAGE_TIMEOUT, connector.connect(trust.name.clone(), raw)).await {
        Err(_) => Err(Fail::new(FailPhase::Tls, FailKind::Timeout, &[timeout_at::TLS]).into()),
        Ok(Err(e)) => {
            trust.handshake_failed();
            match trust.take_failure() {
                Some(CertFailure::Untrusted(info)) => {
                    out.event(&Event::CertUntrusted(Box::new(info)));
                    Err(End::Quiet)
                }
                Some(CertFailure::Changed { pinned, presented }) => {
                    out.event(&Event::CertChanged {
                        pinned,
                        presented: Box::new(presented),
                    });
                    Err(End::Quiet)
                }
                None => {
                    let version = e
                        .get_ref()
                        .and_then(|i| i.downcast_ref::<rustls::Error>())
                        .is_some_and(|r| {
                            matches!(
                                r,
                                rustls::Error::AlertReceived(
                                    rustls::AlertDescription::ProtocolVersion
                                )
                            )
                        });
                    Err(tls_fail(if version {
                        tls_error::PROTOCOL_VERSION
                    } else {
                        tls_error::HANDSHAKE
                    }))
                }
            }
        }
        Ok(Ok(stream)) => {
            let der = trust
                .accepted_certificate()
                .ok_or_else(|| tls_fail(tls_error::OTHER))?;
            out.event(&Event::TlsVerified {
                sha256: myxterm_tlstrust::sha256_fingerprint(&der),
            });
            out.flush();
            Ok(Conn::Tls(Box::new(stream)))
        }
    }
}

fn auth_of(subtype: Choice) -> Option<Auth> {
    match subtype {
        Choice::X509None => Some(Auth::X509None),
        Choice::X509Vnc => Some(Auth::X509Vnc),
        Choice::X509Plain => Some(Auth::X509Plain),
        Choice::None | Choice::VncAuth | Choice::MacAccount => None,
    }
}

/// Dials (or, relayed, waits for the first server byte) and runs the handshake up to ServerInit; reports
/// `Connected` once the canvas is allocated.
async fn connect(
    req: &Request,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
    pace: &mut Pace,
    ring: Arc<Ring>,
) -> Result<Connected, End> {
    let mut reported = Reported(None);
    reported.stage(Stage::Connecting, out);
    let raw = match req.transport {
        Transport::Tcp => Raw::Tcp(guarded(dial(req), rx, pace).await?),
        // No dial, no keepalive, no address. The version deadline starts at the first byte: until then the app's
        // own first-byte timer covers ssh signing in. A wire that ends first is "closed before connected".
        Transport::Relay => {
            guarded(
                async {
                    ring.first_byte().await;
                    Ok(())
                },
                rx,
                pace,
            )
            .await?;
            Raw::Relay(relay::RelayIo {
                ring,
                sink: out.w.clone(),
            })
        }
    };
    reported.stage(Stage::Negotiating, out);
    let mut conn = Conn::Plain(raw);
    let mut hs = Handshake::new(policy(req));
    let mut ob = Outbound::new();
    let mut buf: Box<[u8]> = vec![0u8; READ_BUF].into_boxed_slice();
    let (mut pos, mut len) = (0usize, 0usize);
    let mut stage = hs.stage();
    let mut deadline = Instant::now() + STAGE_TIMEOUT;
    let mut went = false;
    let mut refused = false;
    let mut auth: Option<Auth> = None;
    loop {
        if pos < len {
            let n = hs
                .receive(buf.get(pos..len).unwrap_or(&[]))
                .map_err(|e| hs_end(&hs, e))?;
            pos = pos.saturating_add(n);
        }
        let step = hs.step(&mut ob).map_err(|e| hs_end(&hs, e))?;
        write_hs(&mut conn, &mut ob, glue::phase(hs.stage())).await?;
        if hs.stage() != stage {
            stage = hs.stage();
            deadline = Instant::now() + STAGE_TIMEOUT;
        }
        if !refused && hs.cut_off() == Some(myxterm_rfb::Error::VeNCryptSubtypeRefused) {
            refused = true;
            deadline = Instant::now() + REASON_TIMEOUT;
        }
        if went {
            match stage {
                myxterm_rfb::Stage::Auth | myxterm_rfb::Stage::Result => {
                    reported.stage(Stage::Authenticating, out)
                }
                myxterm_rfb::Stage::Init | myxterm_rfb::Stage::Done => {
                    reported.stage(Stage::Initializing, out)
                }
                _ => {}
            }
        }
        match step {
            Step::NeedMore => {
                if pos < len {
                    continue;
                }
                pos = 0;
                len = read_hs(&mut conn, &mut buf, deadline, rx, pace, &hs, &reported).await?;
            }
            Step::Chose {
                version,
                offered,
                chosen,
            } => {
                let nonce = new_nonce(FailPhase::Negotiate)?;
                out.event(&Event::Security {
                    minor: glue::minor(version),
                    offered: offered_bits(&offered),
                    chosen: chosen.number(),
                    nonce,
                });
                out.flush();
                wait_app(
                    &mut conn,
                    &mut buf,
                    &mut hs,
                    rx,
                    pace,
                    Wait::Go(nonce),
                    &reported,
                )
                .await?;
                hs.proceed(&mut ob).map_err(|e| hs_end(&hs, e))?;
                write_hs(&mut conn, &mut ob, FailPhase::Negotiate).await?;
                went = true;
                auth = match chosen {
                    Outer::None => Some(Auth::None),
                    Outer::VncAuth => Some(Auth::VncAuth),
                    Outer::MacAccount => Some(Auth::MacAccount),
                    Outer::VeNCrypt => None,
                };
                deadline = Instant::now() + STAGE_TIMEOUT;
            }
            Step::StartTls { subtype } => {
                let a =
                    auth_of(subtype).ok_or_else(|| engine(FailPhase::Tls, engine_error::OTHER))?;
                auth = Some(a);
                out.event(&Event::TlsSubtype {
                    subtype: subtype.subtype().unwrap_or(0),
                });
                reported.stage(Stage::Tls, out);
                hs.start_tls(len.saturating_sub(pos))
                    .map_err(|e| hs_end(&hs, e))?;
                let plain = std::mem::replace(&mut conn, Conn::Gone);
                conn = guarded(tls(plain, req, out), rx, pace).await?;
                hs.tls_done().map_err(|e| hs_end(&hs, e))?;
                deadline = Instant::now() + STAGE_TIMEOUT;
            }
            Step::NeedPassword(kind) => {
                reported.stage(Stage::Authenticating, out);
                let nonce = new_nonce(FailPhase::Auth)?;
                out.event(&Event::NeedPassword {
                    nonce,
                    kind: match kind {
                        PasswordKind::VncPassword => CredentialKind::Password,
                        PasswordKind::UserPassword | PasswordKind::MacAccount => {
                            CredentialKind::UserPassword
                        }
                    },
                });
                out.flush();
                let answer = wait_app(
                    &mut conn,
                    &mut buf,
                    &mut hs,
                    rx,
                    pace,
                    Wait::Password(nonce),
                    &reported,
                )
                .await?;
                let Command::Credentials { user, password, .. } = answer else {
                    return Err(engine(FailPhase::Auth, engine_error::OTHER));
                };
                let shape = Fail::new(FailPhase::Auth, FailKind::CredentialShape, &[]);
                let mut entropy = zeroize::Zeroizing::new([0u8; appledh::ENTROPY]);
                if kind == PasswordKind::MacAccount {
                    getrandom::fill(&mut entropy[..])
                        .map_err(|_| engine(FailPhase::Auth, engine_error::RANDOM))?;
                }
                let secret = match (kind, &user) {
                    (PasswordKind::VncPassword, None) => {
                        Secret::Password(password.expose().as_bytes())
                    }
                    (PasswordKind::UserPassword, Some(u)) => Secret::UserPassword {
                        user: u.expose().as_bytes(),
                        password: password.expose().as_bytes(),
                    },
                    (PasswordKind::MacAccount, Some(u)) => Secret::MacAccount {
                        user: u.expose().as_bytes(),
                        password: password.expose().as_bytes(),
                        entropy: &entropy,
                    },
                    _ => return Err(shape.into()),
                };
                hs.password(&secret, &mut ob).map_err(|e| hs_end(&hs, e))?;
                drop((user, password));
                write_hs(&mut conn, &mut ob, FailPhase::Auth).await?;
                deadline = Instant::now() + STAGE_TIMEOUT;
            }
            Step::Done(init) => {
                let a = auth.ok_or_else(|| engine(FailPhase::Init, engine_error::OTHER))?;
                let memory = Fail::new(
                    FailPhase::Init,
                    FailKind::MemoryLimit,
                    &[(SOFT_LIMIT >> 20) as u32],
                );
                let cap = usize::try_from(req.max_pixels)
                    .ok()
                    .and_then(|p| p.checked_mul(4))
                    .ok_or(memory)?;
                // Only whether there is room. The memory itself comes zeroed from the system, a page when it is first used:
                // filling all of it here kept the server waiting for our first message (a second in a debug build on a slow
                // Mac, and the Mac hung up meanwhile) and took memory a small desktop never needs.
                let mut room = Vec::<u8>::new();
                if room.try_reserve_exact(cap).is_err() || ALLOC.budget().in_use() > SOFT_LIMIT {
                    return Err(memory.into());
                }
                drop(room);
                let pixels = vec![0u8; cap];
                let limits = Limits {
                    max_width: req.max_width,
                    max_height: req.max_height,
                    max_pixels: req.max_pixels,
                };
                let encodings = messages::encodings(req.fast, req.clipboard);
                let mut decoder = Decoder::new(init.width, init.height, limits, &encodings)
                    .ok_or_else(|| engine(FailPhase::Init, engine_error::OTHER))?;
                if req.clipboard {
                    decoder.keep_cut_text();
                }
                let _ = out.w.write_all(&proto::connected_frame(
                    init.width,
                    init.height,
                    a,
                    hs.desktop_name(),
                ));
                out.flush();
                return Ok(Connected {
                    live: Live {
                        conn,
                        buf,
                        pos,
                        len,
                    },
                    decoder,
                    pixels,
                    encodings,
                    clip: req.clipboard.then(Clip::default),
                });
            }
        }
    }
}

/// Clipboard text of a session that may exchange it.
#[derive(Default)]
struct Clip {
    /// The server has the Extended Clipboard.
    caps: Option<clipboard::Caps>,
    /// The app has text; the server may ask for it.
    available: bool,
    /// When the app is told that this server can't ask: the server's word about its clipboard comes before its first picture.
    settles: Option<std::time::Instant>,
}

/// For a server that sends no picture at first.
const CLIPBOARD_SETTLES: std::time::Duration = std::time::Duration::from_secs(1);

impl Clip {
    /// The server asks when somebody pastes, so it is only told that there is text.
    fn asks(&self) -> bool {
        self.caps.is_some_and(|c| c.notify)
    }
}

/// The connected session's state.
struct Sess {
    wbuf: Vec<u8>,
    held: Held,
    /// The newest plain move, sent at the end of a command batch.
    moved: Option<(u16, u16)>,
    decoder: Decoder,
    pixels: Vec<u8>,
    damage: Damage,
    resizes: Resizes,
    bell: bool,
    cut: (u32, u64),
    cut_new: bool,
    clip: Option<Clip>,
    /// The pointer was put somewhere by the user (else a nudge happens at the desktop's centre).
    placed: bool,
}

fn input_ok(pace: &Pace) -> bool {
    pace.visible() && !pace.refreshing()
}

impl Sess {
    fn size(&self) -> (u16, u16) {
        self.decoder.size()
    }

    fn push(&mut self, b: &[u8]) {
        self.wbuf.extend_from_slice(b);
    }

    fn ask(&mut self, a: Ask) {
        let (w, h) = self.size();
        self.push(&messages::update_request(a.incremental, 0, 0, w, h));
        self.decoder.requested_update();
    }

    fn flush_move(&mut self) {
        if let Some((x, y)) = self.moved.take() {
            let b = self.held.buttons;
            self.push(&messages::pointer_event(b, x, y));
        }
    }

    /// Key-ups for every held key and a button release.
    fn release(&mut self) {
        self.flush_move();
        let mut ups = [0u32; Held::MAX_KEYS];
        let mut n = 0usize;
        for (slot, k) in ups.iter_mut().zip(self.held.release_keys()) {
            *slot = k;
            n = n.saturating_add(1);
        }
        for k in ups.iter().take(n) {
            self.push(&messages::key_event(false, *k));
        }
        if self.held.buttons != 0 {
            self.held.buttons = 0;
            let (x, y) = (self.held.x, self.held.y);
            self.push(&messages::pointer_event(0, x, y));
        }
    }

    /// Keep-alive (issue #288): the pointer one pixel aside and back to where it was (the desktop's centre if it never
    /// moved: a corner can be one that does something). Never while a button is held.
    fn nudge(&mut self) {
        if self.held.buttons != 0 {
            return;
        }
        self.flush_move();
        let (w, h) = self.size();
        let (x, y) = if self.placed {
            (self.held.x, self.held.y)
        } else {
            (w / 2, h / 2)
        };
        let aside = if x.saturating_add(1) < w {
            x.saturating_add(1)
        } else {
            x.saturating_sub(1)
        };
        self.push(&messages::pointer_event(0, aside, y));
        self.push(&messages::pointer_event(0, x, y));
    }

    /// The app's text, for the server.
    fn local_text(&mut self, text: Option<ClipText>, out: &mut Out) {
        let (Some(c), Some(t)) = (&mut self.clip, text) else {
            return;
        };
        c.available = true;
        let m = match c.caps {
            Some(k) if k.provide => clipboard::provide(t.expose()),
            // It says that it takes no text.
            Some(_) => return,
            None => clipboard::latin1(t.expose()),
        };
        match m {
            Some(m) => self.push(&m),
            None => out.event(&Event::TextNotSent),
        }
    }

    /// The server said nothing about its clipboard: it can't ask for text.
    fn clip_settled(&mut self, out: &mut Out) {
        if self.clip.as_mut().and_then(|c| c.settles.take()).is_some() {
            out.event(&Event::ClipboardReady { asks: false });
        }
    }

    /// Clipboard data of the server, for the app.
    fn remote_clip(&mut self, kept: bool, extended: bool, out: &mut Out) {
        use clipboard::Message as M;
        let Some(c) = &mut self.clip else { return };
        let text = match (kept, extended) {
            (false, _) => M::TooLong,
            (true, false) => M::Provide(clipboard::from_latin1(self.decoder.cut_text())),
            (true, true) => clipboard::parse(self.decoder.cut_text()),
        };
        self.decoder.forget_cut_text();
        match text {
            M::Caps(k) => {
                let new = c.caps != Some(k);
                c.caps = Some(k);
                c.settles = None;
                let asks = c.asks();
                if new {
                    self.wbuf.extend_from_slice(&clipboard::caps());
                    out.event(&Event::ClipboardReady { asks });
                }
            }
            M::Request => out.event(&Event::NeedText),
            M::Peek => {
                let there = c.available;
                self.wbuf.extend_from_slice(&clipboard::notify(there));
            }
            // The server's user copied something: what was offered from here is gone there.
            M::Notify(true) => {
                c.available = false;
                self.wbuf.extend_from_slice(&clipboard::request());
            }
            M::Provide(t) if !t.is_empty() => {
                // The protocol's line ends are CR LF.
                match ClipText::new(t.replace("\r\n", "\n")) {
                    Some(t) => out.event(&Event::RemoteText(t)),
                    None => out.event(&Event::RemoteTextTooLong),
                }
            }
            M::TooLong => out.event(&Event::RemoteTextTooLong),
            M::Notify(false) | M::Provide(_) | M::Other => {}
        }
    }

    /// One command. `Some` ends the session (after the release has been written).
    fn command(&mut self, c: Command, pace: &mut Pace, out: &mut Out) -> Option<End> {
        let now = std::time::Instant::now();
        if myxterm_helper::superseded(
            matches!(c, Command::Disconnect),
            myxterm_helper::disconnecting(),
        ) {
            return None;
        }
        match c {
            Command::Key { keysym, down } => {
                if (!down || input_ok(pace)) && self.held.key(keysym, down) {
                    self.flush_move();
                    self.push(&messages::key_event(down, keysym));
                }
            }
            Command::Pointer { buttons, x, y } => {
                if !input_ok(pace) {
                    return None;
                }
                let (w, h) = self.size();
                let (x, y) = (x.min(w.saturating_sub(1)), y.min(h.saturating_sub(1)));
                if buttons == self.held.buttons {
                    self.moved = Some((x, y));
                } else {
                    self.moved = None;
                    self.held.buttons = buttons;
                    self.push(&messages::pointer_event(buttons, x, y));
                }
                self.held.x = x;
                self.held.y = y;
                self.placed = true;
            }
            Command::Nudge => self.nudge(),
            Command::ClipboardAvailable => {
                if let Some(c) = &mut self.clip {
                    c.available = true;
                    if c.asks() {
                        self.push(&clipboard::notify(true));
                    }
                }
            }
            Command::ClipboardText(text) => self.local_text(text, out),
            Command::ReleaseAll => self.release(),
            Command::Visible { shown, epoch } => {
                if !shown {
                    self.release();
                }
                if let Some(a) = pace.set_visible(shown, epoch, now) {
                    self.ask(a);
                }
            }
            Command::Refresh => {
                if let Some(a) = pace.refresh(now) {
                    self.ask(a);
                }
            }
            Command::Disconnect => {
                self.release();
                return Some(End::Quiet);
            }
            // Wire frames go to the relay's ring in the stdin thread, never here.
            Command::Hello
            | Command::Connect(_)
            | Command::Go { .. }
            | Command::Credentials { .. }
            | Command::Wire(_)
            | Command::WireAck { .. }
            | Command::WireEnd => {}
        }
        None
    }

    /// Server bytes: decoded into the canvas; damage is written as strips at each update's end.
    fn server(&mut self, mut data: &[u8], pace: &mut Pace, out: &mut Out) -> Result<(), End> {
        loop {
            let (w, h) = self.size();
            let n = usize::from(w)
                .checked_mul(usize::from(h))
                .and_then(|p| p.checked_mul(4))
                .ok_or_else(|| engine(FailPhase::Session, engine_error::OTHER))?;
            let pixels = self
                .pixels
                .get_mut(..n)
                .ok_or_else(|| engine(FailPhase::Session, engine_error::OTHER))?;
            let mut canvas = Canvas::new(w, h, pixels)
                .ok_or_else(|| engine(FailPhase::Session, engine_error::OTHER))?;
            let fed = self
                .decoder
                .feed(data, &mut canvas)
                .map_err(|e| End::from(glue::decode_fail(e)))?;
            data = data.get(fed.consumed..).unwrap_or(&[]);
            let Some(event) = fed.event else {
                return Ok(());
            };
            match event {
                update::Event::Damage(r) => self.damage.add(r),
                update::Event::UpdateEnd => {
                    let painted = self.damage.painted();
                    let stride = usize::from(w).saturating_mul(4);
                    let all = self.pixels.get(..n).unwrap_or(&[]);
                    let region = |x: u16, y: u16, rw: u16, rh: u16| myxterm_helper::Region {
                        x,
                        y,
                        width: u32::from(rw),
                        height: u32::from(rh),
                    };
                    let written = match self.damage.take(w, h) {
                        Send::Nothing => Ok(()),
                        Send::Whole => myxterm_helper::write_region(
                            &mut out.w,
                            tag::RECT,
                            all,
                            stride,
                            w,
                            h,
                            region(0, 0, w, h),
                        ),
                        Send::Rects(rs) => rs.iter().try_for_each(|r| {
                            myxterm_helper::write_region(
                                &mut out.w,
                                tag::RECT,
                                all,
                                stride,
                                w,
                                h,
                                region(r.x, r.y, r.width, r.height),
                            )
                        }),
                    };
                    if written.is_err() {
                        return Err(End::Quiet);
                    }
                    if painted {
                        out.small(tag::FRAME_END, &[]);
                    }
                    self.damage.reset();
                    pace.update_end(painted, std::time::Instant::now());
                    self.clip_settled(out);
                }
                update::Event::Resize { width, height } => {
                    if !self.resizes.allow(std::time::Instant::now()) {
                        return Err(
                            Fail::new(FailPhase::Session, FailKind::TooManyResizes, &[]).into()
                        );
                    }
                    let n = usize::from(width)
                        .checked_mul(usize::from(height))
                        .and_then(|p| p.checked_mul(4))
                        .and_then(|n| self.pixels.get_mut(..n))
                        .ok_or_else(|| engine(FailPhase::Session, engine_error::OTHER))?;
                    n.fill(0);
                    let mut p = [0u8; 4];
                    p[..2].copy_from_slice(&width.to_le_bytes());
                    p[2..].copy_from_slice(&height.to_le_bytes());
                    out.small(tag::RESIZE, &p);
                    self.damage.reset();
                    self.damage.all();
                    pace.resized();
                    self.held.x = self.held.x.min(width.saturating_sub(1));
                    self.held.y = self.held.y.min(height.saturating_sub(1));
                }
                update::Event::Bell => self.bell = true,
                update::Event::CutText { kept, extended, .. } if self.clip.is_some() => {
                    self.remote_clip(kept, extended, out);
                }
                update::Event::CutText { len, .. } => {
                    self.cut = (
                        self.cut.0.saturating_add(1),
                        self.cut.1.saturating_add(u64::from(len)),
                    );
                    self.cut_new = true;
                }
            }
        }
    }

    /// The coalesced notices of this loop turn.
    fn notices(&mut self, out: &mut Out) {
        if std::mem::take(&mut self.bell) {
            out.small(tag::BELL, &[]);
        }
        if std::mem::take(&mut self.cut_new) {
            let mut p = [0u8; 12];
            p[..4].copy_from_slice(&self.cut.0.to_le_bytes());
            p[4..].copy_from_slice(&self.cut.1.to_le_bytes());
            out.small(tag::CUT_TEXT_DROPPED, &p);
        }
    }
}

/// Writes what waits for the server; a server that stops reading is `Stalled`.
async fn write_session(conn: &mut Conn, wbuf: &mut Vec<u8>, limit: Duration) -> Result<(), End> {
    if wbuf.is_empty() {
        return Ok(());
    }
    let r = tokio::time::timeout(limit, conn.write_all(wbuf)).await;
    wbuf.clear();
    match r {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(Fail::new(FailPhase::Session, FailKind::Network, &[net_code(&e)]).into()),
        Err(_) => Err(Fail::new(FailPhase::Session, FailKind::Stalled, &[]).into()),
    }
}

/// Ends the session: the release is written (briefly), then the connection is shut down.
async fn finish(conn: &mut Conn, s: &mut Sess, end: End) -> End {
    s.release();
    let _ = write_session(conn, &mut s.wbuf, Duration::from_secs(1)).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), conn.shutdown()).await;
    end
}

async fn session(
    c: Connected,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
    pace: &mut Pace,
) -> End {
    let Connected {
        live,
        decoder,
        pixels,
        encodings,
        clip,
    } = c;
    let Live {
        mut conn,
        mut buf,
        pos,
        len,
    } = live;
    let mut s = Sess {
        wbuf: Vec::with_capacity(2 * WRITE_BUF),
        held: Held::new(),
        moved: None,
        decoder,
        pixels,
        damage: Damage::new(),
        resizes: Resizes::default(),
        bell: false,
        cut: (0, 0),
        cut_new: false,
        clip,
        placed: false,
    };
    s.push(&messages::set_pixel_format(&PixelFormat::BGRX32));
    if let Some((enc, n)) = messages::set_encodings(&encodings) {
        s.push(enc.get(..n).unwrap_or(&[]));
    }
    if let Some(a) = pace.connected(std::time::Instant::now()) {
        s.ask(a);
    }
    if let Some(c) = &mut s.clip {
        c.settles = std::time::Instant::now().checked_add(CLIPBOARD_SETTLES);
    }
    if let Err(e) = write_session(&mut conn, &mut s.wbuf, WRITE_TIMEOUT).await {
        return e;
    }
    if pos < len {
        if let Some(e) = pace.bytes() {
            out.small(tag::REFRESHED, &e.to_le_bytes());
        }
        let rest = buf.get(pos..len).unwrap_or(&[]).to_vec();
        if let Err(e) = s.server(&rest, pace, out) {
            return finish(&mut conn, &mut s, e).await;
        }
        s.notices(out);
        out.flush();
    }
    loop {
        let settles = s.clip.as_ref().and_then(|c| c.settles);
        let wake = [pace.wake(), settles].into_iter().flatten().min();
        let wake = wake.map(Instant::from_std);
        let turn: Result<(), End> = tokio::select! {
            c = rx.recv() => match c {
                // The end of stdin (the app went away): release and end.
                None => Err(End::Quiet),
                Some(first) => {
                    let mut end = None;
                    let mut next = Some(first);
                    let mut taken = 0u32;
                    while let Some(c) = next {
                        if let Some(e) = s.command(c, pace, out) {
                            end = Some(e);
                            break;
                        }
                        taken = taken.saturating_add(1);
                        next = if taken < 64 { rx.try_recv().ok() } else { None };
                    }
                    s.flush_move();
                    end.map_or(Ok(()), Err)
                }
            },
            r = conn.read(&mut buf) => match r {
                Ok(0) => {
                    out.event(&Event::Closed { reason: CloseReason::Server });
                    out.flush();
                    return End::Quiet;
                }
                Ok(n) => {
                    if let Some(e) = pace.bytes() {
                        out.small(tag::REFRESHED, &e.to_le_bytes());
                    }
                    s.server(buf.get(..n).unwrap_or(&[]), pace, out)
                }
                Err(e) => Err(Fail::new(FailPhase::Session, FailKind::Network, &[net_code(&e)]).into()),
            },
            _ = sleep_until(wake) => {
                let now = std::time::Instant::now();
                if pace.refresh_expired(now) {
                    Err(Fail::new(FailPhase::Session, FailKind::RefreshTimeout, &[]).into())
                } else {
                    if settles.is_some_and(|t| t <= now) {
                        s.clip_settled(out);
                    }
                    if let Some(a) = pace.due(now) {
                        s.ask(a);
                    }
                    Ok(())
                }
            }
        };
        s.notices(out);
        out.flush();
        if let Err(e) = turn {
            return finish(&mut conn, &mut s, e).await;
        }
        if let Err(e) = write_session(&mut conn, &mut s.wbuf, WRITE_TIMEOUT).await {
            return e;
        }
    }
}
