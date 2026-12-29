//! `myxterm-rdp-engine`: one RDP session per process (RDP_EMBED_R1 B1). Started by the app with `--engine`;
//! speaks `myxterm_rdp::proto` on stdin/stdout; exits when stdin closes, so it never outlives the app.
//!
//! Connection sequence (RDP_EMBED_R1 B2, P-3: built on `ironrdp-connector`/`ironrdp-async`, not `ironrdp-client`,
//! because MyXterm performs the TLS upgrade itself):
//! 1. TCP, X.224 negotiation offering HYBRID/HYBRID_EX (NLA) and, unless the session requires NLA, SSL
//!    (`myxterm_rdp::negotiation`). Standard RDP Security is offered only by an explicitly configured profile. The
//!    server's selection is checked by `negotiation::decide` before the connector sees it.
//! 2. NLA/TLS sessions use `myxterm_tlstrust`: OS trust store, per host:port pin, and a hard stop on changed
//!    certificates. The profile's Standard Security path instead uses IronRDP's RC4 implementation when negotiated;
//!    it has no TLS certificate and does not authenticate the server. The UI asks for per-connection consent before
//!    releasing a password. Standard Security remains off by default.
//! 3. NLA: CredSSP (NTLM; no Kerberos KDC traffic: the network client refuses every request) bound to the verified
//!    certificate's public key. TLS without NLA: the password goes into Client Info after host consent. Standard
//!    Security: the password is sent only after its untrusted-server consent card.
//! 4. Active stage: graphics decoded into a BGRA image (the graphics pipeline, MS-RDPEGFX, unless the session chose
//!    legacy graphics, see `gfx`); damaged rects go to the app in strips; input arrives as scancode/Unicode/mouse
//!    commands; resize over Display Control when the server offers it.
//!
//! The password: asked for only after certificate validation or the mode-specific consent card, answered with this
//! request's nonce (an early or mismatched answer is discarded or refused), read from an unbuffered stdin into
//! zeroizing buffers, and kept out of the configuration the session holds for reactivations. During CredSSP or the
//! Client Info PDU it necessarily sits in IronRDP's and sspi's own `String`s, which are freed afterwards but not
//! zeroized.
//!
//! Nothing here logs: no tracing subscriber is installed, so IronRDP's, sspi's and ironrdp-egfx's logs (which could
//! name users or carry server-chosen values) go nowhere. Keep it that way. The clipboard channel is registered unless
//! the session's clipboard is Off, the sound channels only if the session asks for sound (playback only, see `sound`).
//! No microphone channel is. The device channel carries the folders the person shares (`folders`: the app does all file
//! work, this process has none), or, in a session with sound and no folder, no device at all (`rdpdr`). Never a printer,
//! a port or a smart card. A session with folders and no sound has the static sound channel too, but one that takes nothing
//! (`no_sound`): Windows wants both.
//!
//! Memory: the whole process has a ceiling (`alloc_cap`), the only `unsafe` code in the helper.

#![deny(unsafe_code)]

mod clipboard;
mod folders;
mod gateway;
mod gfx;
#[cfg(test)]
mod gfx_tests;
mod hold;
mod jitter;
mod no_sound;
mod rdpdr;
mod redirect;
#[cfg(test)]
mod redirect_tests;
mod socket;
mod sound;
mod sound_out;
#[cfg(test)]
mod sound_tests;

/// The process's memory ceiling (RDP_TLS_GFX_R1 B-1): an allocation past it is refused and the helper aborts (core
/// dumps are off: `myxterm_helper::harden`). Numbers: proposed, not measured against a 4K GNOME session (an honest 4K
/// desktop needs roughly the 33 MiB image, one or two 33 MiB surfaces, the 16 MiB small cache and about 120 MiB of
/// Progressive tile state).
const HARD_LIMIT: usize = 768 << 20;
/// Above this high-water mark the session ends cleanly with a message, which is what normally happens first.
const SOFT_LIMIT: usize = 512 << 20;

#[global_allocator]
static ALLOC: myxterm_alloc_cap::Capped = myxterm_alloc_cap::Capped::new(HARD_LIMIT);
const _: () = assert!(SOFT_LIMIT < HARD_LIMIT);

use gateway::Line;
use ironrdp_async::{FramedWrite, NetworkClient};
use ironrdp_connector::connection_activation::ConnectionActivationFactory;
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    BitmapConfig, ClientConnector, ClientConnectorState, ConnectionOutcome, ConnectorError,
    ConnectorErrorKind, ConnectorResult, Credentials, DesktopSize, Sequence as _,
};
use ironrdp_displaycontrol::client::DisplayControlClient;
use ironrdp_displaycontrol::pdu::{
    DeviceScaleFactor, DisplayControlMonitorLayout, MonitorLayoutEntry, MonitorOrientation,
};
use ironrdp_egfx::client::GraphicsPipelineClient;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_input::{Database, MouseButton, MousePosition, Operation, Scancode, WheelRotations};
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::nego::{self, FailureCode};
use ironrdp_pdu::rdp::headers::ShareDataPdu;
use ironrdp_pdu::rdp::suppress_output::SuppressOutputPdu;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use myxterm_rdp::framebuffer::check_size;
use myxterm_rdp::monitors::{Layout, Monitor};
use myxterm_rdp::negotiation::{self, NlaPolicy, Path, Refusal};
use myxterm_rdp::proto::{
    self, Command, ConnectRequest, Event, FailKind, FailPhase, PointerShape, SoundMode, SoundState,
    Stage, VERSION,
};
use myxterm_tlstrust::{CertFailure, CertPin, TlsTrust, Trust};
use std::cell::Cell;
use std::io::{BufWriter, Write};
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::mpsc;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// The whole sign-in (TLS + CredSSP + capability exchange).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(45);
/// How long the helper waits for the app's password after asking (a keychain may ask the user first).
const PASSWORD_TIMEOUT: Duration = Duration::from_secs(120);
/// Input commands waiting for the session loop.
const COMMAND_QUEUE: usize = 1024;

/// Whether a queued command is dropped unacted: everything that waits in front of a `Disconnect` already read from
/// stdin (BUG-070). The stdin thread sets the flag before it queues the Disconnect (`myxterm_helper::disconnecting`).
fn superseded(c: &Command, disconnecting: bool) -> bool {
    myxterm_helper::superseded(matches!(c, Command::Disconnect), disconnecting)
}
/// More graphics resets than this within [`RESET_WINDOW`] end the session (RDP_TLS_GFX_R1 B-4).
const MAX_RESETS: usize = 8;
const RESET_WINDOW: Duration = Duration::from_secs(1);

/// Frames and events to the app (blocking writes: a slow app slows the server down, which is the backpressure).
struct Out {
    w: BufWriter<Box<dyn Write + Send>>,
}

impl Out {
    #[cfg(test)]
    fn nowhere() -> Out {
        Out {
            w: BufWriter::new(Box::new(std::io::sink())),
        }
    }

    fn event(&mut self, e: &Event) -> std::io::Result<()> {
        self.w.write_all(&e.encode())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.w.flush()
    }

    /// Says so if this connection got the cipher of old Windows servers.
    fn cipher<T>(&mut self, tls: &tokio_rustls::client::TlsStream<T>) {
        if myxterm_tls_old_windows::is_old(tls.get_ref().1.negotiated_cipher_suite()) {
            let _ = self.event(&Event::OldCipher);
        }
    }

    fn fail(&mut self, (kind, phase, message): Fail) {
        let _ = self.event(&Event::Failed {
            kind,
            phase,
            message,
        });
        let _ = self.flush();
    }

    /// Sends the `r` part of `image` (clamped to it) in strips that fit one message.
    fn rect(&mut self, image: &DecodedImage, r: &InclusiveRectangle) -> std::io::Result<()> {
        if r.right < r.left || r.bottom < r.top {
            return Ok(());
        }
        let region = myxterm_helper::Region {
            x: r.left,
            y: r.top,
            width: u32::from(r.right - r.left) + 1,
            height: u32::from(r.bottom - r.top) + 1,
        };
        myxterm_helper::write_region(
            &mut self.w,
            proto::tag::RECT,
            image.data(),
            image.stride(),
            image.width(),
            image.height(),
            region,
        )
    }

    fn full(&mut self, image: &DecodedImage) -> std::io::Result<()> {
        if image.width() == 0 || image.height() == 0 {
            return Ok(());
        }
        self.rect(
            image,
            &InclusiveRectangle {
                left: 0,
                top: 0,
                right: image.width() - 1,
                bottom: image.height() - 1,
            },
        )
    }
}

/// CredSSP may ask for network traffic (Kerberos KDC). This engine never makes any: NTLM only in this slice.
struct NoNetwork;

impl NetworkClient for NoNetwork {
    async fn send(&mut self, _request: &NetworkRequest) -> ConnectorResult<Vec<u8>> {
        Err(ironrdp_connector::general_err!(
            "Kerberos network requests are not enabled in this MyXterm build"
        ))
    }
}

fn main() {
    myxterm_helper::start("myxterm-rdp-engine");
    let (tx, rx) = mpsc::channel::<Command>(COMMAND_QUEUE);
    let gone = std::sync::Arc::new(tokio::sync::Notify::new());
    let switch = sound::Switch::default();
    let off = folders::Off::default();
    // stdin: commands, by myxterm_helper's contract (unbuffered and zeroizing, never blocked on a full queue, the exit
    // sequence on EOF): the session ends at every stage when the app goes away, and a stuck runtime can't keep the
    // process alive.
    {
        let gone = gone.clone();
        myxterm_helper::spawn_commands(
            proto::MAX_MESSAGE,
            Command::decode,
            |c| matches!(c, Command::Disconnect),
            with_switch(switch.clone(), with_off(off.clone(), offer_to(tx))),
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
    let mut out = Out {
        w: BufWriter::with_capacity(256 << 10, Box::new(std::io::stdout())),
    };
    rt.block_on(async {
        tokio::select! {
            _ = run(rx, &mut out, &switch, off) => {}
            _ = gone.notified() => {}
        }
    });
    let _ = out.flush();
    // Don't wait for the command thread (blocked on stdin): exit now.
    std::process::exit(myxterm_helper::exit_code::OK);
}

async fn run(
    mut rx: mpsc::Receiver<Command>,
    out: &mut Out,
    switch: &sound::Switch,
    off: folders::Off,
) {
    match rx.recv().await {
        Some(Command::Hello { version }) => {
            let _ = out.event(&Event::HelloAck { version: VERSION });
            if version != VERSION {
                return out.fail(engine_fail("protocol version mismatch"));
            }
        }
        _ => return,
    }
    let mut req = match rx.recv().await {
        Some(Command::Connect(r)) => r,
        _ => return,
    };
    if let Err(e) = validate(&req) {
        return out.fail(engine_fail(e));
    }
    // The player thread sleeps until there is something to play; the device isn't touched before.
    let sound = if req.sound == SoundMode::Off {
        None
    } else {
        switch.start(sound_out::System)
    };
    if sound.is_none() {
        // Also when the system gave no thread: nothing about sound goes to the server then.
        req.sound = SoundMode::Off;
    }
    // Where the connection is, for a timeout's card.
    let phase = Cell::new(FailPhase::Connect);
    let devices = Devices {
        sound,
        folders: (!req.folders.is_empty()).then(|| folders::Shared::new(&req.folders, off)),
    };
    let result = async {
        // The gateway has its own time: a computer that says nothing behind it ends as soon as one without it.
        let reached = match reach(&req, &mut rx, out, &phase).await {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(Ok(None)),
            Err(f) => return Ok(Err(f)),
        };
        tokio::time::timeout(
            HANDSHAKE_TIMEOUT + PASSWORD_TIMEOUT,
            connect(&req, reached, &mut rx, out, &phase, devices),
        )
        .await
    }
    .await;
    match result {
        Ok(Ok(Some(session))) => {
            drop(req);
            session_loop(session, &mut rx, out).await;
        }
        Ok(Ok(None)) => {}
        Ok(Err(f)) => out.fail(f),
        Err(_) => out.fail((
            FailKind::Network,
            phase.get(),
            "timed out while connecting (the server stopped answering, or stopped waiting for the sign-in)"
                .into(),
        )),
    }
}

fn engine_fail(message: impl Into<String>) -> Fail {
    (FailKind::Engine, FailPhase::Engine, message.into())
}

fn validate(r: &ConnectRequest) -> Result<(), &'static str> {
    if r.address_host.is_empty() || r.server_name.is_empty() || r.address_port == 0 {
        return Err("missing address");
    }
    if r.address_host.starts_with('-') || r.address_host.chars().any(|c| c.is_control()) {
        return Err("invalid address");
    }
    if let Some(g) = &r.gateway {
        if !gateway::valid_host(&r.server_name) || g.target_port == 0 {
            return Err(
                "the computer's name can't be given to a gateway: only ASCII letters, digits, dots, hyphens and \
                 underscores, at most 255",
            );
        }
        if !gateway::valid_host(&g.host) || g.port == 0 || g.username.is_empty() {
            return Err("invalid gateway address");
        }
    }
    Ok(())
}

/// The requested desktop size, made valid ([`myxterm_rdp::proto::valid_size`]).
fn desktop_size(w: u16, h: u16) -> DesktopSize {
    let (width, height) = myxterm_rdp::proto::valid_size(w, h);
    DesktopSize { width, height }
}

/// The computer's TLS, over its socket or a gateway's tunnel.
type Tls = tokio_rustls::client::TlsStream<Line>;

/// RDP packets use TLS for the normal policy or the underlying line for explicitly selected Standard Security.
enum Transport {
    Tls(Tls),
    Standard(Line),
}

impl Transport {
    fn line(&self) -> &Line {
        match self {
            Self::Tls(tls) => tls.get_ref().0,
            Self::Standard(line) => line,
        }
    }

    fn tcp(&self) -> &std::sync::Arc<tokio::net::TcpStream> {
        self.line().tcp()
    }

    fn into_line(self) -> Line {
        match self {
            Self::Tls(tls) => tls.into_inner().0,
            Self::Standard(line) => line,
        }
    }
}

impl AsyncRead for Transport {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tls(tls) => Pin::new(tls).poll_read(cx, buf),
            Self::Standard(line) => Pin::new(line).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for Transport {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match self.get_mut() {
            Self::Tls(tls) => Pin::new(tls).poll_write(cx, buf),
            Self::Standard(line) => Pin::new(line).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tls(tls) => Pin::new(tls).poll_flush(cx),
            Self::Standard(line) => Pin::new(line).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<std::io::Result<()>> {
        match self.get_mut() {
            Self::Tls(tls) => Pin::new(tls).poll_shutdown(cx),
            Self::Standard(line) => Pin::new(line).poll_shutdown(cx),
        }
    }
}

/// Pointer updates from the server are decoded (not drawn into the image: no software rendering) so the app can
/// show a matching cursor (issue #324). Only the shape's name leaves the helper ([`PointerShape`]).
const SERVER_POINTER: bool = true;

fn wire(tcp: tokio::net::TcpStream) -> socket::Wire {
    socket::Wire(std::sync::Arc::new(tcp))
}

struct Session {
    /// The socket under `framed`.
    tcp: std::sync::Arc<tokio::net::TcpStream>,
    /// Folder data for the server, sent behind everything else.
    bulk: folders::Bulk,
    framed: ironrdp_tokio::TokioFramed<Transport>,
    stage: ActiveStage,
    image: DecodedImage,
    activation: ironrdp_connector::connection_activation::ConnectionActivationFactory,
    refresh_rect_support: bool,
    suppress_output_support: bool,
    /// The graphics pipeline's diagnostics (None with legacy graphics).
    gfx: Option<gfx::Shared>,
    /// The confirmed GFX capabilities were checked against ours.
    gfx_confirm_checked: bool,
    /// The pipeline (see `gfx::Diag::opens`) that check was made for; a reopened one is checked again.
    gfx_opens_seen: u32,
    /// The desktop size the app was last told about.
    reported: (u16, u16),
    /// The pointer shape the app was last told about (None: not yet on this connection).
    pointer: Option<PointerShape>,
    /// When the last graphics resets happened (bounded, for the rate limit).
    resets: std::collections::VecDeque<Instant>,
    resets_seen: u32,
    /// Where this connection goes and how it signed in (for a handover).
    leg: Leg,
    /// The password-free connector configuration (a handover's connection starts from it).
    config: ironrdp_connector::Config,
}

impl Session {
    /// Ends the session: everything it held is gone when this returns, but a gateway's tunnel (see [`tunnel_of`]).
    fn into_line(self) -> Option<Line> {
        tunnel_of(self.framed)
    }
}

/// One connection's identity, kept for a server handover.
#[derive(Clone)]
struct Leg {
    /// Where a handover goes again.
    peer: Peer,
    server_name: String,
    legacy_graphics: bool,
    /// The first connection signed in with NLA (a handover is followed only then).
    nla: bool,
    /// Handovers followed so far.
    handovers: u8,
    /// What the session's clipboard may carry (Off: the channel isn't registered at all).
    clipboard: myxterm_rdp::proto::ClipboardMode,
    /// The clipboard bridge's state for this connection (a handover gets a fresh one).
    clip: std::sync::Arc<std::sync::Mutex<clipboard::Shared>>,
    devices: Devices,
    /// The gateway's limit for a session without a key or the mouse.
    idle: Option<Duration>,
}

/// The only place a connection's handover may go to.
#[derive(Clone)]
enum Peer {
    /// The address actually connected to (never resolved again).
    Direct(std::net::SocketAddr),
    /// The same computer through the same gateway's open tunnel, never beside it.
    Gateway { host: String, port: u16 },
}

/// What the person shares with the remote computer besides the clipboard. A handover keeps it.
#[derive(Clone, Default)]
struct Devices {
    /// None: nothing is played, and no sound channel is registered but the empty one folders need. The mute state is in here.
    sound: Option<sound::Sound>,
    /// None: nothing is shared, and no drive is ever announced.
    folders: Option<folders::Shared>,
}

/// Registers the static sound channel and the device channel, both or neither: Windows uses neither without the other
/// (docs/design/RDP_SOUND.md, BUG-247). In a session with only one of the two things the other channel is an empty one
/// ([`no_sound`], [`rdpdr`]). The dynamic sound channel is in [`dynamic_channels`], for a session with sound only.
fn with_devices(connector: ClientConnector, d: &Devices) -> ClientConnector {
    let connector = match (&d.sound, &d.folders) {
        (Some(s), _) => connector.with_static_channel(s.static_channel()),
        (None, Some(_)) => connector.with_static_channel(no_sound::NoSound),
        (None, None) => return connector,
    };
    match &d.folders {
        Some(f) => connector.with_static_channel(f.channel()),
        None => connector.with_static_channel(rdpdr::NoDevices),
    }
}

/// Registers the clipboard channel unless the session's clipboard is Off (RDP_CLIPBOARD_R1 B7).
fn with_clipboard(
    connector: ClientConnector,
    mode: myxterm_rdp::proto::ClipboardMode,
    clip: &std::sync::Arc<std::sync::Mutex<clipboard::Shared>>,
) -> ClientConnector {
    if mode == myxterm_rdp::proto::ClipboardMode::Off {
        return connector;
    }
    let files = mode == myxterm_rdp::proto::ClipboardMode::TextAndFiles;
    connector.with_static_channel(ironrdp_cliprdr::CliprdrClient::new(Box::new(
        clipboard::Bridge::new(clip.clone(), files),
    )))
}

/// A typed failure: kind, phase, raw text for Details.
type Fail = (FailKind, FailPhase, String);

/// A connector error in `phase` (the caller's phase; CredSSP errors name their own).
fn connector_fail(e: &ConnectorError, phase: FailPhase, legacy_graphics: bool) -> Fail {
    let text = format!("{}", e.report());
    let (kind, phase) = match e.kind() {
        ConnectorErrorKind::Negotiation(f) => (negotiation_failure(f.code()), FailPhase::X224),
        ConnectorErrorKind::Credssp(_) => (FailKind::Authentication, FailPhase::CredSsp),
        ConnectorErrorKind::AccessDenied => (FailKind::Authentication, phase),
        // The server hung up (MCS Disconnect Provider Ultimatum) in the middle of the connection sequence, after
        // the security exchange. GNOME Remote Desktop does exactly this when the client data has no graphics
        // pipeline flag ("Client did not advertise support for the Graphics Pipeline"), which is the case only with
        // legacy graphics. Inferred, not stated by the server: the card keeps the raw text.
        ConnectorErrorKind::Decode(_)
            if legacy_graphics && text.contains("disconnect provider ultimatum") =>
        {
            (FailKind::GraphicsPipelineRequired, phase)
        }
        ConnectorErrorKind::Custom if text.contains("read") || text.contains("write") => {
            (FailKind::Network, phase)
        }
        _ => (FailKind::Protocol, phase),
    };
    (kind, phase, text)
}

/// An RDP Negotiation Failure (MS-RDPBCGR 2.2.1.2.2) from the server.
fn negotiation_failure(code: FailureCode) -> FailKind {
    if code == FailureCode::SSL_NOT_ALLOWED_BY_SERVER {
        // "The server only allows Standard RDP Security."
        FailKind::StandardSecurityOnly
    } else if code == FailureCode::SSL_REQUIRED_BY_SERVER {
        // TLS without NLA only, and this request didn't offer it (NLA required).
        FailKind::NlaNotOffered
    } else {
        FailKind::UnsupportedSecurity
    }
}

/// The card for a server selection `negotiation::decide` refused. Nothing secret was read or sent yet.
fn refusal_fail(r: Refusal) -> Fail {
    let (kind, selected) = match r {
        Refusal::StandardSecurity => (FailKind::StandardSecurityOnly, negotiation::PROTOCOL_RDP),
        Refusal::NlaRequired { selected } => (FailKind::NlaNotOffered, selected),
        Refusal::NotRequested { selected } => (FailKind::UnsupportedSecurity, selected),
    };
    (
        kind,
        FailPhase::X224,
        format!(
            "the server selected {} (selectedProtocol 0x{selected:08x}); no TLS handshake was made and no password \
             was read",
            negotiation::describe(selected)
        ),
    )
}

/// X.224 Connection Request and Confirm. The server's selection is decided here (`negotiation::decide`), before the
/// connector applies its own check, so every refusal names what the server selected.
async fn negotiate(
    framed: &mut ironrdp_tokio::TokioFramed<Line>,
    connector: &mut ClientConnector,
    policy: NlaPolicy,
) -> Result<Path, Fail> {
    let mut buf = ironrdp_core::WriteBuf::new();
    let mut path = None;
    while !connector.should_perform_security_upgrade() {
        buf.clear();
        let written = if let Some(hint) = connector.next_pdu_hint() {
            let pdu = framed
                .read_by_hint(hint)
                .await
                .map_err(|e| (FailKind::Network, FailPhase::X224, e.to_string()))?;
            if matches!(
                connector.state,
                ClientConnectorState::ConnectionInitiationWaitConfirm { .. }
            ) {
                path = Some(check_confirm(&pdu, policy)?);
            }
            connector.step(&pdu, framed.last_read_at(), &mut buf)
        } else {
            connector.step_no_input(&mut buf)
        }
        .map_err(|e| connector_fail(&e, FailPhase::X224, false))?;
        if written.size().is_some() {
            framed
                .write_all(buf.filled())
                .await
                .map_err(|e| (FailKind::Network, FailPhase::X224, e.to_string()))?;
        }
    }
    path.ok_or_else(|| {
        (
            FailKind::Protocol,
            FailPhase::X224,
            "no X.224 Connection Confirm".to_string(),
        )
    })
}

/// The server's X.224 Connection Confirm, checked against `policy`.
fn check_confirm(pdu: &[u8], policy: NlaPolicy) -> Result<Path, Fail> {
    let confirm = ironrdp_core::decode::<ironrdp_pdu::x224::X224<nego::ConnectionConfirm>>(pdu)
        .map_err(|e| (FailKind::Protocol, FailPhase::X224, e.to_string()))?
        .0;
    match confirm {
        nego::ConnectionConfirm::Response { protocol, .. } => {
            negotiation::decide(policy, protocol.bits()).map_err(refusal_fail)
        }
        nego::ConnectionConfirm::Failure { code } => Err((
            negotiation_failure(code),
            FailPhase::X224,
            format!("the server answered with an RDP Negotiation Failure ({code:?})"),
        )),
    }
}

/// A line to the computer that nothing was said on yet.
struct Reached {
    line: Line,
    client_addr: std::net::SocketAddr,
    peer: Peer,
    limits: myxterm_rdp::proto::GatewayLimits,
}

/// The way to the computer: its own address, or a gateway and its channel. `Ok(None)` as for [`connect`].
async fn reach(
    req: &ConnectRequest,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
    phase: &Cell<FailPhase>,
) -> Result<Option<Reached>, Fail> {
    let _ = out.event(&Event::Stage(Stage::Connecting));
    let _ = out.flush();
    let net = |e: String| (FailKind::Network, FailPhase::Connect, e);
    let tcp = tokio::time::timeout(
        CONNECT_TIMEOUT,
        tokio::net::TcpStream::connect((req.address_host.as_str(), req.address_port)),
    )
    .await
    .map_err(|_| net("timed out".to_string()))?
    .map_err(|e| net(e.to_string()))?;
    let _ = tcp.set_nodelay(true);
    let client_addr = tcp.local_addr().map_err(|e| net(e.to_string()))?;
    let peer = tcp.peer_addr().map_err(|e| net(e.to_string()))?;

    let (line, peer, limits) = match &req.gateway {
        None => (
            Line::Direct(wire(tcp)),
            Peer::Direct(peer),
            Default::default(),
        ),
        Some(g) => {
            phase.set(FailPhase::Gateway);
            let through = gateway::connect(req, g, tcp, rx, out);
            let Some((line, limits)) = tokio::time::timeout(gateway::TOTAL_TIMEOUT, through)
                .await
                .map_err(|_| {
                    let text = "timed out at the gateway".to_string();
                    (FailKind::Network, FailPhase::Gateway, text)
                })??
            else {
                return Ok(None);
            };
            let peer = Peer::Gateway {
                host: req.server_name.clone(),
                port: g.target_port,
            };
            (line, peer, limits)
        }
    };
    Ok(Some(Reached {
        line,
        client_addr,
        peer,
        limits,
    }))
}

/// The full connection sequence. `Ok(None)` = ended with a certificate card (already sent). `phase` follows the
/// connection, for the card of a timeout.
async fn connect(
    req: &ConnectRequest,
    reached: Reached,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
    phase: &Cell<FailPhase>,
    devices: Devices,
) -> Result<Option<Session>, Fail> {
    let Reached {
        line,
        client_addr,
        peer,
        limits,
    } = reached;
    // The gateway's limits hold before the computer hears of a clipboard or a folder.
    let mut devices = devices;
    if limits.no_folders {
        devices.folders = None;
    }
    let clipboard = if limits.no_clipboard {
        myxterm_rdp::proto::ClipboardMode::Off
    } else {
        req.clipboard
    };

    let config = connector_config(req)?;
    let (drdynvc, gfx_diag) = dynamic_channels(req.legacy_graphics, devices.sound.as_ref());
    let clip = std::sync::Arc::new(std::sync::Mutex::new(clipboard::Shared::default()));
    let connector = ClientConnector::new(config, client_addr).with_static_channel(drdynvc);
    let connector = if req.policy == NlaPolicy::Standard {
        connector.with_rc4_encryption()
    } else {
        connector
    };
    let mut connector = with_devices(with_clipboard(connector, clipboard, &clip), &devices);

    phase.set(FailPhase::X224);
    let mut framed = ironrdp_tokio::TokioFramed::new(line);
    let path = negotiate(&mut framed, &mut connector, req.policy)
        .await
        .map_err(|f| with_gateway_end(f, framed.get_inner().0))?;
    let nla = path == Path::Nla;
    // Belt and braces over `negotiate`: the connector's own reading of the selection must agree.
    match &connector.state {
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol }
            if negotiation::decide(req.policy, selected_protocol.bits()) == Ok(path) => {}
        _ => {
            return Err((
                FailKind::Protocol,
                FailPhase::X224,
                "the connection sequence disagrees with the negotiated security".into(),
            ));
        }
    }
    let should_upgrade = ironrdp_async::skip_connect_begin(&mut connector);

    let (transport, leftover, server_public_key) = if path == Path::Standard {
        phase.set(FailPhase::Capabilities);
        let _ = out.event(&Event::Stage(Stage::StandardSecurity));
        let _ = out.flush();
        let (line, leftover) = framed.into_inner();
        (Transport::Standard(line), leftover, Vec::new())
    } else {
        phase.set(FailPhase::Tls);
        let _ = out.event(&Event::Stage(Stage::Tls));
        let _ = out.flush();
        let (line, leftover) = framed.into_inner();
        // Nothing may arrive between the X.224 Connection Confirm and the TLS handshake: such bytes are cleartext
        // from anyone on the path and must never be parsed as if they came through the verified channel.
        if !leftover.is_empty() {
            return Err(plaintext_before_tls());
        }
        drop(leftover);
        let tls_fail = |e: String| (FailKind::Tls, FailPhase::Tls, e);
        let trust = tls_trust(&req.server_name, req.pin.map(CertPin)).map_err(|e| tls_fail(e.0))?;
        let connector_tls = tokio_rustls::TlsConnector::from(trust.config.clone());
        let tls = match connector_tls.connect(trust.name.clone(), line).await {
            Ok(s) => s,
            Err(e) => {
                trust.handshake_failed();
                return match trust.take_failure() {
                    Some(CertFailure::Untrusted(info)) => {
                        let _ = out.event(&Event::CertUntrusted(Box::new(info)));
                        let _ = out.flush();
                        Ok(None)
                    }
                    Some(CertFailure::Changed { pinned, presented }) => {
                        let _ = out.event(&Event::CertChanged {
                            pinned,
                            presented: Box::new(presented),
                        });
                        let _ = out.flush();
                        Ok(None)
                    }
                    None => Err(tls_fail(myxterm_tlstrust::describe_handshake_io_error(&e))),
                };
            }
        };
        out.cipher(&tls);
        let cert = trust
            .accepted_certificate()
            .ok_or_else(|| tls_fail("no server certificate".to_string()))?;
        let server_public_key = public_key(&cert).ok_or_else(|| {
            tls_fail("the server certificate has no readable public key".to_string())
        })?;
        (Transport::Tls(tls), Default::default(), server_public_key)
    };

    // The app requests the password after certificate verification or its explicit Standard Security consent card.
    // The configuration the session keeps for reactivations, taken before any password is in it.
    let activation_config = password_free(&connector.config);
    // A password the app sent before this request (a stale keychain read meant for an earlier helper, say) is
    // discarded unread; only an answer carrying this request's nonce is used.
    match drain_early(rx) {
        Drain::Open => {}
        Drain::Gone => return Ok(None),
    }
    phase.set(FailPhase::Engine);
    let nonce = new_nonce()?;
    let _ = out.event(&Event::NeedPassword { nonce, nla });
    let _ = out.flush();
    let asked_at = Instant::now();
    let (password, blank) = match wait_for_password(rx, nonce).await? {
        Some(p) => p,
        None => return Ok(None),
    };
    // Checked before the password goes anywhere: an empty one signs in with NLA only when the user said so (#471).
    let Some(autologon) = myxterm_rdp::proto::autologon(nla, password.0.is_empty(), blank) else {
        return Err(engine_fail("no password arrived; nothing was sent"));
    };
    connector.config.credentials = Credentials::UsernamePassword {
        username: req.username.clone(),
        password: password.0.to_string(),
    };
    // TLS path: INFO_AUTOLOGON only with a password, else the server shows its own sign-in screen. NLA: the server
    // already has the credentials from CredSSP, an account without a password included (issue #471).
    connector.config.autologon = autologon;
    drop(password);

    let upgraded = ironrdp_async::mark_as_upgraded(should_upgrade, &mut connector);
    let mut framed = ironrdp_tokio::TokioFramed::new_with_leftover(transport, leftover);
    phase.set(if nla {
        FailPhase::CredSsp
    } else {
        FailPhase::Capabilities
    });
    let _ = out.event(&Event::Stage(if nla {
        Stage::Authenticating
    } else {
        Stage::Negotiating
    }));
    let _ = out.flush();
    let outcome = ironrdp_async::connect_finalize(
        upgraded,
        connector,
        &mut framed,
        &mut NoNetwork,
        ironrdp_connector::ServerName::new(req.server_name.clone()),
        server_public_key,
        None,
    )
    .await
    .map_err(|e| {
        let mut f = connector_fail(&e, FailPhase::Capabilities, req.legacy_graphics);
        // The server dropped the connection while the user was deciding or typing (servers stop waiting after a
        // while): say that, not "couldn't reach" or a wrong password (RDP_TLS_GFX_R1 A-5).
        if f.0 == FailKind::Network && asked_at.elapsed() > Duration::from_secs(15) {
            f.2 = format!(
                "the server closed the connection while MyXterm waited for the sign-in ({} s); servers stop waiting after a while. Reconnect. ({})",
                asked_at.elapsed().as_secs(),
                f.2
            );
        }
        with_gateway_end(f, framed.get_inner().0.line())
    })?;
    let result = match outcome {
        ConnectionOutcome::Connected(r) => r,
        // Q3.7: a redirection during the connection sequence (load balancing) is not followed; a handover in the
        // connected session is (see `handover`).
        ConnectionOutcome::Redirected(_) => {
            return Err((
                FailKind::RedirectRefused,
                FailPhase::Capabilities,
                "the server redirected the connection during sign-in (load balancing to another session host), \
                 which this version doesn't follow. Use \"Open in system client\""
                    .into(),
            ));
        }
    };
    let leg = Leg {
        peer,
        server_name: req.server_name.clone(),
        legacy_graphics: req.legacy_graphics,
        nla,
        handovers: 0,
        clipboard,
        clip,
        devices,
        idle: match limits.idle_minutes {
            0 => None,
            m => Some(Duration::from_secs(u64::from(m) * 60)),
        },
    };
    let session = session_from(
        result,
        framed,
        activation_config,
        gfx_diag,
        leg,
        FailPhase::Capabilities,
    )?;
    let _ = out.event(&Event::Connected {
        width: session.image.width(),
        height: session.image.height(),
        nla,
    });
    let _ = out.flush();
    Ok(Some(session))
}

/// Drdynvc with Display Control, unless legacy graphics the graphics pipeline, and in a session with sound its channel.
///
/// All are registered so that the server may close and reopen them: xrdp does that with the graphics channel on
/// every desktop resize, and a channel that can be opened only once answers the second open with "no listener",
/// after which the server draws nothing and the desktop stays black (RC1 S11.04).
fn dynamic_channels(
    legacy_graphics: bool,
    sound: Option<&sound::Sound>,
) -> (ironrdp_dvc::DrdynvcClient, Option<gfx::Shared>) {
    let mut drdynvc = ironrdp_dvc::DrdynvcClient::new()
        .with_dynamic_channel_factory(ironrdp_displaycontrol::CHANNEL_NAME, || {
            DisplayControlClient::new(|_| Ok(Vec::new()))
        });
    let gfx_diag = if legacy_graphics {
        None
    } else {
        let diag = gfx::Shared::default();
        let for_pipeline = diag.clone();
        drdynvc = drdynvc.with_dynamic_channel_factory(ironrdp_egfx::CHANNEL_NAME, move || {
            gfx::pipeline(&for_pipeline)
        });
        Some(diag)
    };
    if let Some(sound) = sound.cloned() {
        drdynvc = drdynvc
            .with_dynamic_channel_factory(ironrdp_rdpsnd::client::DVC_CHANNEL_NAME, move || {
                sound.dynamic_channel()
            });
    }
    (drdynvc, gfx_diag)
}

/// The active session for a finished connection sequence.
fn session_from(
    result: ironrdp_connector::ConnectionResult,
    framed: ironrdp_tokio::TokioFramed<Transport>,
    activation_config: ironrdp_connector::Config,
    gfx_diag: Option<gfx::Shared>,
    leg: Leg,
    phase: FailPhase,
) -> Result<Session, Fail> {
    let tcp = framed.get_inner().0.tcp().clone();
    if leg.devices.folders.is_some() {
        socket::limit(&tcp);
    }
    let (w, h) = (result.desktop_size.width, result.desktop_size.height);
    check_size(w, h).map_err(|e| (FailKind::Protocol, phase, e.to_string()))?;
    let image = DecodedImage::new(PixelFormat::BgrA32, w, h);
    let config = activation_config.clone();
    let refresh_rect_support = result.refresh_rect_support;
    let suppress_output_support = result.suppress_output_support;
    // Not the result's factory: that one holds a copy of the configuration with the password, for the whole session
    // (RDP_EMBED_R1 Q3.8). This one was built from the configuration before the password went in. The strings
    // IronRDP and sspi used are freed with the connector, but not zeroized (they are plain `String`s inside those
    // crates).
    let activation = ConnectionActivationFactory::new(
        activation_config,
        result.io_channel_id,
        result.user_channel_id,
    );
    drop(result.activation_factory);
    let stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: SERVER_POINTER,
        pointer_software_rendering: false,
    }
    .build();
    Ok(Session {
        tcp,
        bulk: folders::Bulk::default(),
        framed,
        stage,
        image,
        activation,
        refresh_rect_support,
        suppress_output_support,
        gfx: gfx_diag,
        gfx_confirm_checked: false,
        gfx_opens_seen: 0,
        reported: (w, h),
        pointer: None,
        resets: std::collections::VecDeque::with_capacity(MAX_RESETS + 1),
        resets_seen: 0,
        leg,
        config,
    })
}

/// How long a whole handover (reconnect, TLS, RDSTLS, connection sequence) may take.
const HANDOVER_TIMEOUT: Duration = Duration::from_secs(30);

/// Follows a server handover (see `redirect`): a new connection to the same address with RDSTLS and the one-time
/// credentials, accepting only the certificate the redirection named. The old connection is already closed; with a
/// gateway its tunnel is `line`, and the new connection is another channel in it.
async fn follow_handover(
    out: &mut Out,
    line: Option<Line>,
    leg: &Leg,
    config: &ironrdp_connector::Config,
    h: &redirect::Handover,
) -> Result<Next, Fail> {
    use ironrdp_pdu::nego::{
        ConnectionRequest, ConnectionRequestWithOpaqueRoutingToken, OpaqueRoutingToken,
        RequestFlags, SecurityProtocol,
    };
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let rfail = |kind: FailKind, m: String| (kind, FailPhase::Redirection, m);
    let net = |e: std::io::Error| rfail(FailKind::Network, e.to_string());
    let mut line = match (&leg.peer, line) {
        (Peer::Direct(peer), _) => {
            let tcp = tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(peer))
                .await
                .map_err(|_| rfail(FailKind::Network, "timed out reconnecting".into()))?
                .map_err(net)?;
            let _ = tcp.set_nodelay(true);
            Line::Direct(wire(tcp))
        }
        (Peer::Gateway { host, port }, Some(Line::Gateway(mut tunnel))) => {
            gateway::reopen(&mut tunnel, host, *port)
                .await
                .map_err(|(kind, _, m)| rfail(kind, m))?;
            Line::Gateway(tunnel)
        }
        (Peer::Gateway { .. }, _) => {
            return Err(rfail(
                FailKind::Engine,
                "the gateway's tunnel is gone".into(),
            ));
        }
    };
    let client_addr = line.tcp().local_addr().map_err(net)?;
    // X.224 with the routing token, asking for RDSTLS (and SSL, as FreeRDP does); only RDSTLS is accepted, since
    // TLS alone would mean putting the one-time password into the Client Info PDU.
    let request = ConnectionRequestWithOpaqueRoutingToken {
        request: ConnectionRequest {
            nego_data: None,
            flags: RequestFlags::empty(),
            protocol: SecurityProtocol::RDSTLS | SecurityProtocol::SSL,
            correlation_info: None,
        },
        routing_token: OpaqueRoutingToken(h.routing_token.clone()),
    };
    let bytes = ironrdp_core::encode_vec(&ironrdp_pdu::x224::X224(request))
        .map_err(|e| rfail(FailKind::Engine, e.to_string()))?;
    line.write_all(&bytes).await.map_err(net)?;
    line.flush().await.map_err(net)?;
    let mut framed = ironrdp_tokio::TokioFramed::new(line);
    let confirm = framed
        .read_by_hint(&ironrdp_pdu::X224_HINT)
        .await
        .map_err(net)?
        .to_vec();
    let selected =
        match ironrdp_core::decode::<ironrdp_pdu::x224::X224<nego::ConnectionConfirm>>(&confirm)
            .map_err(|e| rfail(FailKind::Protocol, e.to_string()))?
            .0
        {
            nego::ConnectionConfirm::Response { protocol, .. } => protocol,
            nego::ConnectionConfirm::Failure { code } => {
                return Err(rfail(
                    FailKind::Protocol,
                    format!("the server refused the handover connection ({code:?})"),
                ));
            }
        };
    if selected != SecurityProtocol::RDSTLS {
        return Err(rfail(
            FailKind::RedirectRefused,
            format!(
                "for the handover the server selected {} instead of RDSTLS; MyXterm doesn't send the one-time \
                 password any other way",
                negotiation::describe(selected.bits())
            ),
        ));
    }
    let (line, leftover) = framed.into_inner();
    if !leftover.is_empty() {
        return Err(rfail(
            FailKind::Protocol,
            "the server sent data before the TLS handshake of the handover".into(),
        ));
    }
    // Only the certificate the redirection named (it came over the verified first connection); the handshake
    // signature is verified as for any pin. No trust card on this leg: any other certificate is a hard stop.
    let trust = tls_trust(&leg.server_name, Some(CertPin(h.certificate_sha256)))
        .map_err(|e| rfail(FailKind::Tls, e.0))?;
    let mut tls = match tokio_rustls::TlsConnector::from(trust.config.clone())
        .connect(trust.name.clone(), line)
        .await
    {
        Ok(s) => s,
        Err(e) => {
            trust.handshake_failed();
            return Err(match trust.take_failure() {
                Some(_) => rfail(
                    FailKind::Tls,
                    "the computer presented another certificate than the one the redirection named; nothing \
                     was sent"
                        .into(),
                ),
                None => rfail(FailKind::Tls, myxterm_tlstrust::describe_handshake_io_error(&e)),
            });
        }
    };
    out.cipher(&tls);
    let cert = trust
        .accepted_certificate()
        .ok_or_else(|| rfail(FailKind::Tls, "no server certificate".into()))?;
    let server_public_key = public_key(&cert).ok_or_else(|| {
        rfail(
            FailKind::Tls,
            "the certificate has no readable public key".into(),
        )
    })?;
    // RDSTLS: the server's capabilities, our one-time credentials, the server's verdict.
    let mut caps = [0u8; redirect::CAPABILITIES_LEN];
    tls.read_exact(&mut caps).await.map_err(net)?;
    redirect::check_capabilities(&caps).map_err(|m| rfail(FailKind::Protocol, m))?;
    let auth = redirect::auth_request(h).map_err(|m| rfail(FailKind::Engine, m))?;
    tls.write_all(&auth).await.map_err(net)?;
    tls.flush().await.map_err(net)?;
    drop(auth);
    let mut rsp = [0u8; redirect::AUTH_RESPONSE_LEN];
    tls.read_exact(&mut rsp).await.map_err(net)?;
    match redirect::check_auth_response(&rsp) {
        Ok(()) => {}
        Err(redirect::AuthFailure::Malformed) => {
            return Err(rfail(
                FailKind::Protocol,
                "the RDSTLS answer is malformed".into(),
            ));
        }
        Err(redirect::AuthFailure::Refused(code)) => {
            return Err(rfail(
                FailKind::Authentication,
                format!(
                    "RDSTLS result 0x{code:08x} ({})",
                    redirect::result_name(code)
                ),
            ));
        }
    }
    // The rest of the connection sequence is IronRDP's, started where its own security negotiation would have
    // left it. Client Info: the handover's user name, no password, no autologon (the one-time password went
    // through RDSTLS only).
    let mut cfg = config.clone();
    cfg.credentials = Credentials::UsernamePassword {
        username: h.username.to_string(),
        password: String::new(),
    };
    cfg.domain = None;
    cfg.autologon = false;
    let activation_config = password_free(&cfg);
    let (drdynvc, gfx_diag) = dynamic_channels(leg.legacy_graphics, leg.devices.sound.as_ref());
    let next_clip = std::sync::Arc::new(std::sync::Mutex::new(clipboard::Shared::default()));
    if let Some(sound) = &leg.devices.sound {
        // What the old connection still had to play belongs to the screen that is gone.
        sound.player.new_connection();
    }
    let mut connector = with_devices(
        with_clipboard(
            ClientConnector::new(cfg, client_addr),
            leg.clipboard,
            &next_clip,
        ),
        &leg.devices,
    )
    .with_static_channel(drdynvc)
    .with_cluster_data(ironrdp_pdu::gcc::ClientClusterData {
        flags: ironrdp_pdu::gcc::RedirectionFlags::REDIRECTION_SUPPORTED
            | ironrdp_pdu::gcc::RedirectionFlags::REDIRECTED_SESSION_FIELD_VALID,
        redirection_version: ironrdp_pdu::gcc::RedirectionVersion::V4,
        redirected_session_id: h.session_id,
    });
    // Hand the server's Connection Confirm to IronRDP as if it had sent the request itself (it can't request RDSTLS):
    // it then knows the server's negotiation flags, so it asks for the MCS message channel when the server supports
    // extended client data, and connect-time auto-detection runs on that channel as the server expects.
    connector.state = ClientConnectorState::ConnectionInitiationWaitConfirm {
        requested_protocol: SecurityProtocol::RDSTLS | SecurityProtocol::SSL,
    };
    let mut scratch = ironrdp_core::WriteBuf::new();
    connector
        .step(&confirm, None, &mut scratch)
        .map_err(|e| rfail(FailKind::Protocol, format!("{}", e.report())))?;
    if !matches!(
        connector.state,
        ClientConnectorState::EnhancedSecurityUpgrade { selected_protocol }
            if selected_protocol == SecurityProtocol::RDSTLS
    ) {
        return Err(rfail(
            FailKind::Protocol,
            "the handover's connection sequence disagrees with the negotiated security".into(),
        ));
    }
    let should_upgrade = ironrdp_async::skip_connect_begin(&mut connector);
    let upgraded = ironrdp_async::mark_as_upgraded(should_upgrade, &mut connector);
    // RDSTLS was completed and checked above. IronRDP's generic upgrade transition would otherwise start a second
    // RDSTLS capabilities exchange; resume at the first post-authentication MCS packet.
    connector.state = ClientConnectorState::BasicSettingsExchangeSendInitial {
        selected_protocol: SecurityProtocol::RDSTLS,
    };
    let mut framed = ironrdp_tokio::TokioFramed::new(Transport::Tls(tls));
    let _ = (upgraded, server_public_key);
    let next = Leg {
        handovers: leg.handovers + 1,
        clip: next_clip,
        ..leg.clone()
    };
    let result = match finalize_handover(connector, &mut framed, leg.legacy_graphics).await? {
        Finalized::Connected(r) => *r,
        // The handover's server hands over again before the session starts (GNOME: greeter, then session).
        Finalized::Redirect(pdu) => {
            let line = tunnel_of(framed);
            return Ok(Next::Redirect(pdu, next, line));
        }
    };
    session_from(
        result,
        framed,
        activation_config,
        gfx_diag,
        next,
        FailPhase::Redirection,
    )
    .map(|s| Next::Session(Box::new(s)))
}

/// The user channel id while the connector is before or in licensing (the initiator of our replies).
fn licensing_user_channel(state: &ClientConnectorState) -> Option<u16> {
    match state {
        ClientConnectorState::ConnectTimeAutoDetection {
            user_channel_id, ..
        }
        | ClientConnectorState::LicensingExchange {
            user_channel_id, ..
        } => Some(*user_channel_id),
        _ => None,
    }
}

/// Connect-time auto-detection ([MS-RDPBCGR] 3.2.5.14) for requests IronRDP doesn't take in this phase: RTT is
/// answered, a bandwidth measurement is timed and its Stop answered with the result, anything else needs no answer.
#[derive(Default)]
struct AutoDetect {
    started: Option<Instant>,
    bytes: u32,
}

impl AutoDetect {
    fn answer(
        &mut self,
        request: ironrdp_pdu::rdp::autodetect::AutoDetectRequest,
        now: Instant,
    ) -> Option<ironrdp_pdu::rdp::autodetect::AutoDetectRspPdu> {
        use ironrdp_pdu::rdp::autodetect::{
            AutoDetectRequest as Q, AutoDetectResponse as A, AutoDetectRspPdu,
            BW_RESULTS_CONNECT_TIME, BW_START_CONNECT_TIME, BW_STOP_CONNECT_TIME,
        };
        match request {
            Q::RttRequest {
                sequence_number, ..
            } => Some(AutoDetectRspPdu::new(A::RttResponse { sequence_number })),
            Q::BandwidthMeasureStart { request_type, .. }
                if request_type == BW_START_CONNECT_TIME =>
            {
                self.started = Some(now);
                self.bytes = 0;
                None
            }
            Q::BandwidthMeasurePayload { payload, .. } => {
                if self.started.is_some() {
                    let n = u32::try_from(payload.len())
                        .unwrap_or(u32::MAX)
                        .saturating_add(8);
                    self.bytes = self.bytes.saturating_add(n);
                }
                None
            }
            Q::BandwidthMeasureStop {
                sequence_number,
                request_type,
                ..
            } if request_type == BW_STOP_CONNECT_TIME => {
                let delta = self
                    .started
                    .take()
                    .map(|t| u32::try_from(now.duration_since(t).as_millis()).unwrap_or(u32::MAX))
                    .unwrap_or(0)
                    .max(1);
                Some(AutoDetectRspPdu::new(A::BandwidthMeasureResults {
                    sequence_number,
                    response_type: BW_RESULTS_CONNECT_TIME,
                    time_delta_ms: delta,
                    byte_count: std::mem::take(&mut self.bytes),
                }))
            }
            _ => None,
        }
    }
}

/// Where a handover's connection ended up.
enum Next {
    Session(Box<Session>),
    /// Its server redirected again during the connection sequence; the leg it would follow from.
    Redirect(
        Box<ironrdp_pdu::rdp::server_redirection::ServerRedirectionPdu>,
        Leg,
        /// See [`tunnel_of`].
        Option<Line>,
    ),
}

/// A gateway's tunnel out of a connection that ends, for the next one. A direct connection is closed instead: the server
/// hands its socket over.
fn tunnel_of(framed: ironrdp_tokio::TokioFramed<Transport>) -> Option<Line> {
    let (transport, _) = framed.into_inner();
    let line = transport.into_line();
    matches!(line, Line::Gateway(_)).then_some(line)
}

/// A failure on a line the gateway ended names that instead of what broke because of it.
fn with_gateway_end(f: Fail, line: &Line) -> Fail {
    match line.gateway_end() {
        Some((kind, text)) => (kind, f.1, text),
        None => f,
    }
}

enum Finalized {
    Connected(Box<ironrdp_connector::ConnectionResult>),
    Redirect(Box<ironrdp_pdu::rdp::server_redirection::ServerRedirectionPdu>),
}

/// The handover connection's sequence after RDSTLS (no CredSSP): `ironrdp_async::connect_finalize`'s loop, with one
/// addition. A FreeRDP-based server may send a PDU during licensing that isn't a licensing PDU (IronRDP would refuse
/// it as "invalid securityHeaderFlags"); exactly that case is looked at before IronRDP sees it: a Server Redirection
/// is handed back (another handover), a Set Error Info names its error, anything else ends with the PDU's first
/// bytes in the details (debug builds only; such a PDU carries no secret).
async fn finalize_handover(
    mut connector: ClientConnector,
    framed: &mut ironrdp_tokio::TokioFramed<Transport>,
    legacy_graphics: bool,
) -> Result<Finalized, Fail> {
    let rfail = |kind: FailKind, m: String| (kind, FailPhase::Redirection, m);
    let cfail = |e: &ConnectorError| {
        let (kind, _, text) = connector_fail(e, FailPhase::Redirection, legacy_graphics);
        (kind, FailPhase::Redirection, text)
    };
    let mut buf = ironrdp_core::WriteBuf::new();
    let mut autodetect = AutoDetect::default();
    loop {
        if connector.should_perform_multitransport() {
            ironrdp_async::complete_multitransport(
                &mut connector,
                framed,
                ironrdp_connector::MultitransportResult::Failure(
                    ironrdp_pdu::rdp::multitransport::MultitransportResponsePdu::E_ABORT,
                ),
            )
            .await
            .map_err(|e| cfail(&e))?;
            continue;
        }
        buf.clear();
        let written = match connector.next_pdu_hint() {
            Some(hint) => {
                let pdu = framed
                    .read_by_hint(hint)
                    .await
                    .map_err(|e| rfail(FailKind::Network, e.to_string()))?;
                let licensing = matches!(
                    connector.state,
                    ClientConnectorState::ConnectTimeAutoDetection { .. }
                        | ClientConnectorState::LicensingExchange { .. }
                );
                if licensing {
                    let stray = redirect::stray_during_licensing(&pdu);
                    if !matches!(stray, redirect::Stray::Redirect(_)) {
                        // Debug builds: the whole frame (licensing-phase frames other than a redirection carry no
                        // secret).
                        redirect::debug_log(&format!(
                            "handover licensing frame ({} bytes): {}",
                            pdu.len(),
                            redirect::hex(&pdu, 4096)
                        ));
                    }
                    match stray {
                        redirect::Stray::Licensing => {}
                        redirect::Stray::Redirect(r) => {
                            return Ok(Finalized::Redirect(r));
                        }
                        redirect::Stray::Heartbeat => continue,
                        // IronRDP answers auto-detect itself on its message channel before licensing.
                        redirect::Stray::AutoDetect { channel, .. }
                            if Some(channel) == connector.message_channel_id
                                && matches!(
                                    connector.state,
                                    ClientConnectorState::ConnectTimeAutoDetection { .. }
                                ) => {}
                        redirect::Stray::DeactivateAll => {
                            return Err(rfail(
                                FailKind::Protocol,
                                "the server ended the session during setup (Deactivate All)".into(),
                            ));
                        }
                        redirect::Stray::AutoDetect { channel, request } => {
                            let user = licensing_user_channel(&connector.state);
                            if let Some(reply) = autodetect.answer(request, Instant::now())
                                && let Some(user) = user
                                && let Ok(body) = ironrdp_core::encode_vec(&reply)
                                && let Some(frame) =
                                    redirect::send_data_request(user, channel, &body)
                            {
                                framed
                                    .write_all(&frame)
                                    .await
                                    .map_err(|e| rfail(FailKind::Network, e.to_string()))?;
                            }
                            continue;
                        }
                        redirect::Stray::ErrorInfo(None) => continue,
                        redirect::Stray::ErrorInfo(Some(text)) => {
                            return Err(rfail(
                                FailKind::Protocol,
                                format!(
                                    "the server reported an error during the handover's licensing: {text}"
                                ),
                            ));
                        }
                        redirect::Stray::Other(head) => {
                            return Err(rfail(
                                FailKind::Protocol,
                                if cfg!(debug_assertions) {
                                    format!(
                                        "[{head}] the server sent a non-licensing PDU during licensing"
                                    )
                                } else {
                                    "the server sent a non-licensing PDU during licensing".into()
                                },
                            ));
                        }
                    }
                }
                connector
                    .step(&pdu, framed.last_read_at(), &mut buf)
                    .map_err(|e| {
                        let mut f = cfail(&e);
                        // Debug builds: what IronRDP refused during licensing (a licensing PDU carries no secret;
                        // a redirection never gets here).
                        // The frame first: the card caps its text.
                        if licensing && cfg!(debug_assertions) {
                            f.2 = format!("[frame {}] {}", redirect::hex(&pdu, 40), f.2);
                        }
                        f
                    })
            }
            None => connector.step_no_input(&mut buf).map_err(|e| cfail(&e)),
        }?;
        if written.size().is_some() {
            framed
                .write_all(buf.filled())
                .await
                .map_err(|e| rfail(FailKind::Network, e.to_string()))?;
        }
        if let Some(outcome) = connector.state.take_outcome() {
            return match outcome {
                ConnectionOutcome::Connected(r) => Ok(Finalized::Connected(Box::new(r))),
                ConnectionOutcome::Redirected(r) => Ok(Finalized::Redirect(r)),
            };
        }
    }
}

fn plaintext_before_tls() -> Fail {
    (
        FailKind::Protocol,
        FailPhase::X224,
        "the server sent data before the TLS handshake (refused: it could not have come through the verified \
         connection). No password was sent"
            .into(),
    )
}

/// A copy of `config` with no password in it.
fn password_free(config: &ironrdp_connector::Config) -> ironrdp_connector::Config {
    let mut c = config.clone();
    c.credentials = Credentials::UsernamePassword {
        username: match &config.credentials {
            Credentials::UsernamePassword { username, .. } => username.clone(),
            Credentials::SmartCard { .. } => String::new(),
        },
        password: String::new(),
    };
    c.autologon = false;
    c
}

/// A fresh random nonce for one password request (aws-lc-rs's CSPRNG through rustls).
fn new_nonce() -> Result<u64, Fail> {
    nonce_from(|b| {
        rustls::crypto::aws_lc_rs::default_provider()
            .secure_random
            .fill(b)
            .map_err(|_| ())
    })
}

/// A nonce from `fill`; a failing random source ends the connection (never a predictable nonce such as 0).
fn nonce_from(fill: impl FnOnce(&mut [u8]) -> Result<(), ()>) -> Result<u64, Fail> {
    myxterm_helper::nonce_from(fill).ok_or_else(|| {
        engine_fail("the system's secure random number generator failed; nothing was sent")
    })
}

/// The stdin thread's way into the session's queue: never blocks (myxterm_helper retries a full queue, then gives
/// the session up).
fn offer_to(tx: mpsc::Sender<Command>) -> impl FnMut(Command) -> myxterm_helper::Offer<Command> {
    move |c| match tx.try_send(c) {
        Ok(()) => myxterm_helper::Offer::Sent,
        Err(mpsc::error::TrySendError::Full(c)) => myxterm_helper::Offer::Full(c),
        Err(mpsc::error::TrySendError::Closed(_)) => myxterm_helper::Offer::Closed,
    }
}

/// Mute is applied here, on the stdin thread, and never queued (see [`sound::Switch`]).
fn with_switch(
    switch: sound::Switch,
    mut offer: impl FnMut(Command) -> myxterm_helper::Offer<Command>,
) -> impl FnMut(Command) -> myxterm_helper::Offer<Command> {
    move |c| {
        if switch.takes(&c) {
            myxterm_helper::Offer::Sent
        } else {
            offer(c)
        }
    }
}

/// "Stop sharing" is noted on the stdin thread and then queued like any command: a connection being made drops its queue,
/// and must not offer the folders after all.
fn with_off(
    off: folders::Off,
    mut offer: impl FnMut(Command) -> myxterm_helper::Offer<Command>,
) -> impl FnMut(Command) -> myxterm_helper::Offer<Command> {
    move |c| {
        if matches!(c, Command::StopFolders) {
            off.set();
        }
        offer(c)
    }
}

/// [`offer_to`] as the stdin thread uses it, with a chosen stall time: `false` when the session is gone or the queue
/// stayed full.
#[cfg(test)]
fn forward_within(tx: &mpsc::Sender<Command>, c: Command, stall: Duration) -> bool {
    let retry = myxterm_helper::TIMING.retry;
    myxterm_helper::offer_within(&mut offer_to(tx.clone()), c, stall, retry).is_ok()
}

enum Drain {
    Open,
    Gone,
}

/// Drops every command queued before the password request (early passwords included, wiped on drop).
fn drain_early(rx: &mut mpsc::Receiver<Command>) -> Drain {
    loop {
        match rx.try_recv() {
            Ok(Command::Disconnect) => return Drain::Gone,
            Ok(_) => {}
            Err(mpsc::error::TryRecvError::Empty) => return Drain::Open,
            Err(mpsc::error::TryRecvError::Disconnected) => return Drain::Gone,
        }
    }
}

/// Waits for the app's [`Command::Password`] answering `nonce`. Input that raced ahead is dropped (nothing is
/// connected yet). A password with another nonce ends the connection. `Ok(None)`: the app disconnected or went away.
async fn wait_for_password(
    rx: &mut mpsc::Receiver<Command>,
    nonce: u64,
) -> Result<Option<(myxterm_rdp::proto::SecretText, bool)>, Fail> {
    let wait = async {
        loop {
            match rx.recv().await {
                Some(Command::Password {
                    nonce: n,
                    secret,
                    blank,
                }) if n == nonce => {
                    return Ok(Some((secret, blank)));
                }
                Some(Command::Password { .. }) => {
                    return Err(engine_fail(
                        "a password arrived for another request; nothing was sent",
                    ));
                }
                Some(Command::Disconnect) | None => return Ok(None),
                Some(_) => {}
            }
        }
    };
    tokio::time::timeout(PASSWORD_TIMEOUT, wait)
        .await
        .map_err(|_| engine_fail("no password arrived from the app"))?
}

/// The connector configuration for `req`, with no password in it (one is set only after the certificate check).
#[allow(deprecated)] // IronRDP 0.14 still requires this field in Config literals; audio_playback_mode is authoritative.
fn connector_config(req: &ConnectRequest) -> Result<ironrdp_connector::Config, Fail> {
    let requested = negotiation::requested(req.policy);
    let size = desktop_size(req.width, req.height);
    let scale = u32::from(req.scale.clamp(100, 500));
    let config = ironrdp_connector::Config {
        desktop_size: size,
        monitor_layout: None,
        desktop_scale_factor: scale,
        desktop_physical_size: None,
        desktop_orientation: None,
        // The same value a later resize sends (review of #354, F8).
        device_scale_factor: Some(
            ironrdp_displaycontrol::pdu::DeviceScaleFactor::from_desktop_scale_factor(scale)
                .value(),
        ),
        monitor_extended_layout: None,
        relative_mouse_input: false,
        // `requestedProtocols` exactly as `negotiation::requested` says (asserted in the tests).
        enable_tls: requested & negotiation::PROTOCOL_SSL != 0,
        enable_credssp: requested & negotiation::PROTOCOL_HYBRID != 0,
        enable_standard_rdp_security: req.policy == NlaPolicy::Standard,
        credentials: Credentials::UsernamePassword {
            username: req.username.clone(),
            // No password yet: it is asked for after the certificate is verified (see below).
            password: String::new(),
        },
        domain: (!req.domain.is_empty()).then(|| req.domain.clone()),
        client_build: 0,
        client_name: "myxterm".into(),
        keyboard_type: ironrdp_pdu::gcc::KeyboardType::IBM_ENHANCED,
        keyboard_subtype: 0,
        keyboard_functional_keys_count: 12,
        keyboard_layout: 0x409,
        connection_type: ironrdp_pdu::gcc::ConnectionType::Lan,
        ime_file_name: String::new(),
        bitmap: Some(BitmapConfig {
            lossy_compression: false,
            color_depth: 32,
            codecs: ironrdp_pdu::rdp::capability_sets::client_codecs_capabilities(&[])
                .map_err(engine_fail)?,
            drawing_orders: false,
        }),
        dig_product_id: String::new(),
        client_dir: String::new(),
        alternate_shell: String::new(),
        work_dir: String::new(),
        remote_application_mode: false,
        rail_support_level: ironrdp_pdu::rdp::capability_sets::RailSupportLevel::empty(),
        platform: ironrdp_pdu::rdp::capability_sets::MajorPlatformType::UNSPECIFIED,
        hardware_id: None,
        request_data: None,
        autologon: false,
        enable_audio_playback: false,
        enable_audio_capture: false,
        redirect_multiple_audio_devices: false,
        audio_playback_mode: Some(if req.sound == SoundMode::Off {
            ironrdp_connector::AudioPlaybackMode::Disabled
        } else {
            ironrdp_connector::AudioPlaybackMode::Client
        }),
        performance_flags: ironrdp_pdu::rdp::client_info::PerformanceFlags::default(),
        license_cache: None,
        timezone_info: ironrdp_pdu::rdp::client_info::TimezoneInfo::default(),
        dynamic_time_zone: None,
        compression_type: None,
        enable_server_pointer: SERVER_POINTER,
        pointer_software_rendering: false,
        multitransport_flags: None,
        // RNS_UD_CS_SUPPORT_DYNVC_GFX_PROTOCOL, with the pipeline registered on drdynvc (see `connect`).
        support_dyn_vc_gfx_protocol: !req.legacy_graphics,
        rdp_version: ironrdp_pdu::gcc::RdpVersion::V5_PLUS,
    };
    Ok(config)
}

/// TLS to a computer or a gateway: the certificate is checked as everywhere, and the cipher suite of Windows Server 2012 R2
/// and 2008 R2 is offered as the last choice (BUG-323).
fn tls_trust(host: &str, pin: Option<CertPin>) -> Result<TlsTrust, myxterm_tlstrust::BuildError> {
    let versions = [&rustls::version::TLS13, &rustls::version::TLS12];
    let provider = myxterm_tls_old_windows::provider();
    TlsTrust::with_provider(host, &Trust::Platform, pin, &versions, provider)
}

/// `subjectPublicKey` of the certificate: what CredSSP binds to (MS-CSSP 3.1.5).
fn public_key(der: &[u8]) -> Option<Vec<u8>> {
    let (_, cert) = x509_parser::parse_x509_certificate(der).ok()?;
    Some(cert.public_key().subject_public_key.data.to_vec())
}

async fn write(
    framed: &mut ironrdp_tokio::TokioFramed<Transport>,
    frame: &[u8],
) -> Result<(), Fail> {
    framed
        .write_all(frame)
        .await
        .map_err(|e| (FailKind::Network, FailPhase::Session, e.to_string()))
}

enum Flow {
    Continue,
    Closed(String),
    /// The server handed the session over (Server Redirection PDU).
    Redirect(Box<ironrdp_pdu::rdp::server_redirection::ServerRedirectionPdu>),
}

/// The last key or mouse input, for a gateway's idle limit. Its deadline is one wake-up far ahead, not a timer that runs.
struct Idle(Instant);

impl Idle {
    fn note(&mut self, c: &Command, now: Instant) {
        if matches!(
            c,
            Command::Key { .. }
                | Command::Unicode { .. }
                | Command::MouseMove { .. }
                | Command::MouseButton { .. }
                | Command::Wheel { .. }
        ) {
            self.0 = now;
        }
    }

    /// `None` also for a limit beyond what a clock can hold.
    fn deadline(&self, limit: Option<Duration>) -> Option<Instant> {
        self.0.checked_add(limit?)
    }
}

async fn session_loop(mut s: Session, rx: &mut mpsc::Receiver<Command>, out: &mut Out) {
    let mut db = Database::new();
    let mut visible = true;
    // Graphics arrived while hidden: repaint everything when shown.
    let mut stale = false;
    let mut pending_resize: Option<Wanted> = None;
    let mut resize_reported = false;
    let connected_at = Instant::now();
    let mut closing: Option<Instant> = None;
    // What the app knows about the sound, and when it may be told next (one deadline after a change, no timer).
    let mut sound_told = SoundState::Off;
    let mut sound_last: Option<Instant> = None;
    let mut sound_due: Option<Instant> = None;
    folders_start(&mut s, out);
    let mut idle = Idle(Instant::now());
    let mut hold = hold::Hold::default();
    loop {
        let mut keys_wait = lock_clip(&s).offers.until(Instant::now());
        while let Some(c) = hold.next(keys_wait.is_some()) {
            if let Err(f) = input(&mut s, &mut db, c, out).await {
                return out.fail(f);
            }
        }
        if hold.is_empty() {
            keys_wait = None; // nothing to wake up for
        }
        let idle_deadline = idle.deadline(s.leg.idle);
        let deadline = closing.map(|t| t + Duration::from_secs(2));
        let clip_deadline = lock_clip(&s).deadline();
        let folder_deadline = s.leg.devices.folders.as_ref().and_then(|f| f.deadline());
        let tcp = s.tcp.clone();
        tokio::select! {
            pdu = s.framed.read_pdu() => {
                let (action, payload) = match pdu {
                    Ok(p) => p,
                    Err(e) => {
                        if closing.is_some() || e.kind() == std::io::ErrorKind::UnexpectedEof {
                            let _ = out.event(&Event::Closed { reason: if closing.is_some() {
                                String::new()
                            } else {
                                "the server closed the connection".into()
                            }});
                        } else {
                            let f = (FailKind::Network, FailPhase::Session, e.to_string());
                            out.fail(with_gateway_end(f, s.framed.get_inner().0.line()));
                        }
                        let _ = out.flush();
                        return;
                    }
                };
                match process(&mut s, action, &payload, visible, &mut stale, out).await {
                    Ok(Flow::Continue) => {
                        if let Err(f) = clip_flush(&mut s, out).await {
                            return out.fail(f);
                        }
                        folders_flush(&mut s, out);
                    }
                    Ok(Flow::Closed(reason)) => {
                        let _ = out.event(&Event::Closed { reason });
                        let _ = out.flush();
                        return;
                    }
                    Ok(Flow::Redirect(pdu)) => {
                        match handover(s, *pdu, rx, out).await {
                            Some(next) => {
                                s = next;
                                db = Database::new();
                                hold.clear();
                                stale = false;
                                folders_start(&mut s, out);
                                if s.leg.devices.sound.is_some() {
                                    sound_due = Some(Instant::now() + sound::HANDOVER_GRACE);
                                }
                                pending_resize = None;
                                if !visible {
                                    // The new server doesn't know the tab is hidden.
                                    let _ = set_visible(&mut s, true, &mut visible, &mut stale, out).await;
                                    let _ = set_visible(&mut s, false, &mut visible, &mut stale, out).await;
                                }
                                continue;
                            }
                            None => return,
                        }
                    }
                    Err(f) => return out.fail(with_gfx_notes(&s, f)),
                }
                if let Some(want) = pending_resize.take() {
                    let late = connected_at.elapsed() > Duration::from_secs(10);
                    match resize(&mut s, want, late, &mut resize_reported, out).await {
                        Ok(waits) => pending_resize = waits,
                        Err(f) => return out.fail(f),
                    }
                }
            }
            cmd = rx.recv(), if closing.is_none() => {
                let Some(cmd) = cmd else {
                    // The app is gone: say goodbye to the server and stop.
                    let _ = shutdown(&mut s).await;
                    return;
                };
                if superseded(&cmd, myxterm_helper::disconnecting()) {
                    continue;
                }
                idle.note(&cmd, Instant::now());
                let r = match cmd {
                    Command::Disconnect => {
                        // Whatever was queued in front of this was dropped, the pane's own key releases included:
                        // no key or button stays down in the session that is left behind.
                        hold.clear();
                        let _ = input(&mut s, &mut db, Command::ReleaseAll, out).await;
                        let _ = shutdown(&mut s).await;
                        closing = Some(Instant::now());
                        Ok(())
                    }
                    Command::Resize { width, height, scale } => {
                        let want = Wanted::One(width, height, scale);
                        resize(&mut s, want, false, &mut resize_reported, out).await
                            .map(|waits| pending_resize = waits)
                    }
                    Command::Monitors(layout) => {
                        let want = Wanted::Several(layout);
                        resize(&mut s, want, false, &mut resize_reported, out).await
                            .map(|waits| pending_resize = waits)
                    }
                    Command::Visible(v) => set_visible(&mut s, v, &mut visible, &mut stale, out).await,
                    Command::ClipboardAvailable => {
                        lock_clip(&s).offer_text();
                        clip_flush(&mut s, out).await
                    }
                    Command::ClipboardText { id, text } => {
                        lock_clip(&s).answer_text(id, text);
                        clip_flush(&mut s, out).await
                    }
                    Command::FetchChunk { list, index, offset, len } => {
                        lock_clip(&s).fetch_chunk(list, index, offset, len, Instant::now());
                        clip_flush(&mut s, out).await
                    }
                    Command::OfferFiles { generation, files } => {
                        lock_clip(&s).offer_files(generation, files);
                        clip_flush(&mut s, out).await
                    }
                    Command::WithdrawFiles => {
                        lock_clip(&s).withdraw_files();
                        clip_flush(&mut s, out).await
                    }
                    Command::FileChunk { stream, data } => {
                        lock_clip(&s).answer_chunk(stream, data);
                        clip_flush(&mut s, out).await
                    }
                    Command::Folder(reply) => {
                        if let Some(f) = &s.leg.devices.folders {
                            f.reply(reply);
                        }
                        folders_flush(&mut s, out);
                        Ok(())
                    }
                    Command::StopFolders => {
                        folders_stop(&mut s);
                        folders_flush(&mut s, out);
                        Ok(())
                    }
                    other => {
                        let wait = lock_clip(&s).offers.until(Instant::now()).is_some();
                        match hold.pass(other, wait) {
                            Some(c) => input(&mut s, &mut db, c, out).await,
                            None => Ok(()),
                        }
                    }
                };
                if let Err(f) = r {
                    return out.fail(f);
                }
            }
            _ = sleep_until(clip_deadline), if closing.is_none() => {
                lock_clip(&s).expire(Instant::now());
                if let Err(f) = clip_flush(&mut s, out).await {
                    return out.fail(f);
                }
            }
            _ = sleep_until(keys_wait), if closing.is_none() => {} // the top of the loop sends them
            _ = sleep_until(folder_deadline), if closing.is_none() => {
                if let Some(f) = &s.leg.devices.folders {
                    f.expire(Instant::now());
                }
                folders_flush(&mut s, out);
            }
            // Folder data: a small slice when the line has room and no key or mouse movement waits.
            _ = socket::room(&tcp), if closing.is_none() && !s.bulk.is_empty() && rx.is_empty() => {
                if let Err(f) = write(&mut s.framed, s.bulk.next()).await {
                    return out.fail(f);
                }
                folders_flush(&mut s, out);
            }
            _ = sound::changed(s.leg.devices.sound.as_ref()), if closing.is_none() && sound_due.is_none() => {
                let now = Instant::now();
                sound_due = Some(sound_last.map_or(now, |t| (t + sound::REPORT_EVERY).max(now)));
            }
            _ = sleep_until(sound_due), if closing.is_none() => {
                sound_due = None;
                if let Some(state) = s.leg.devices.sound.as_ref().map(|x| x.state())
                    && state != sound_told
                {
                    sound_told = state;
                    sound_last = Some(Instant::now());
                    let _ = out.event(&Event::Sound(state));
                    let _ = out.flush();
                }
            }
            _ = sleep_until(idle_deadline), if closing.is_none() => {
                return out.fail((
                    FailKind::GatewayIdle,
                    FailPhase::Session,
                    format!(
                        "no key and no mouse movement for {} minutes, the gateway's limit",
                        s.leg.idle.unwrap_or_default().as_secs() / 60
                    ),
                ));
            }
            _ = sleep_until(deadline) => {
                let _ = out.event(&Event::Closed { reason: String::new() });
                let _ = out.flush();
                return;
            }
        }
    }
}

/// A server handover from the session loop: checks it, closes the old connection, follows it. `None`: the session
/// ended (a card or a goodbye was already sent).
async fn handover(
    s: Session,
    pdu: ironrdp_pdu::rdp::server_redirection::ServerRedirectionPdu,
    rx: &mut mpsc::Receiver<Command>,
    out: &mut Out,
) -> Option<Session> {
    let refuse = |out: &mut Out, m: String| {
        out.fail((FailKind::RedirectRefused, FailPhase::Session, m));
    };
    // Secrets out of the PDU first (wiped whatever happens next).
    let h = match redirect::handover(pdu) {
        Ok(h) => h,
        Err(redirect::Refused(m)) => {
            refuse(out, m);
            return None;
        }
    };
    if !s.leg.nla {
        refuse(
            out,
            "the server asked to hand the session over after a sign-in without NLA; MyXterm follows a \
             handover only after NLA"
                .into(),
        );
        return None;
    }
    if s.leg.handovers >= myxterm_rdp::sequence::MAX_HANDOVERS {
        refuse(
            out,
            "the server asked for another handover; MyXterm follows at most two".into(),
        );
        return None;
    }
    let _ = out.event(&Event::Stage(Stage::Redirecting));
    let _ = out.flush();
    let leg = s.leg.clone();
    let config = s.config.clone();
    // The old connection ends before the new one starts (the server hands the socket over).
    let mut line = s.into_line();
    // Input queued for the old desktop is dropped; a Disconnect ends everything.
    if let Drain::Gone = drain_early(rx) {
        return None;
    }
    let mut leg = leg;
    let mut h = h;
    let result = loop {
        let follow = follow_handover(out, line.take(), &leg, &config, &h);
        let follow = tokio::time::timeout(HANDOVER_TIMEOUT, follow);
        let r = tokio::select! {
            r = follow => r.unwrap_or_else(|_| Err((
                FailKind::Network,
                FailPhase::Redirection,
                "the handover timed out".into(),
            ))),
            _ = wait_for_disconnect(rx) => return None,
        };
        match r {
            Ok(Next::Session(s)) => break Ok(*s),
            Err(f) => break Err(f),
            // Handed over again during the connection sequence: the same rules, counted against the same cap.
            Ok(Next::Redirect(pdu, next, tunnel)) => {
                if next.handovers >= myxterm_rdp::sequence::MAX_HANDOVERS {
                    break Err((
                        FailKind::RedirectRefused,
                        FailPhase::Redirection,
                        "the server asked for another handover; MyXterm follows at most two".into(),
                    ));
                }
                match redirect::handover(*pdu) {
                    Ok(again) => {
                        h = again;
                        leg = next;
                        line = tunnel;
                    }
                    Err(redirect::Refused(m)) => {
                        break Err((FailKind::RedirectRefused, FailPhase::Redirection, m));
                    }
                }
            }
        }
    };
    drop(h);
    match result {
        Ok(next) => {
            let _ = out.event(&Event::Redirected {
                width: next.image.width(),
                height: next.image.height(),
            });
            let _ = out.flush();
            Some(next)
        }
        Err(f) => {
            out.fail(f);
            None
        }
    }
}

/// Resolves when the app disconnects or goes away; other commands (input for a desktop that isn't there) are
/// dropped.
async fn wait_for_disconnect(rx: &mut mpsc::Receiver<Command>) {
    loop {
        match rx.recv().await {
            Some(Command::Disconnect) | None => return,
            Some(_) => {}
        }
    }
}

fn lock_clip(s: &Session) -> std::sync::MutexGuard<'_, clipboard::Shared> {
    s.leg.clip.lock().unwrap_or_else(|e| e.into_inner())
}

/// A connection begins: "stop sharing" may have come while it was made.
fn folders_start(s: &mut Session, out: &mut Out) {
    if s.leg.devices.folders.as_ref().is_some_and(|f| f.stopped()) {
        folders_stop(s);
    }
    folders_flush(s, out);
}

fn folders_stop(s: &mut Session) {
    if let Some(d) = s.stage.get_svc_processor_mut::<folders::Drives>() {
        d.stop();
    }
}

/// Takes what the folder channel queued: requests to the app, packets for the server to [`Session::bulk`]. Nothing here
/// ends the session.
fn folders_flush(s: &mut Session, out: &mut Out) {
    let Some(f) = &s.leg.devices.folders else {
        return;
    };
    let (messages, asks, state) = f.flush(s.bulk.len());
    if let Some(state) = state {
        let _ = out.event(&Event::Folders(state));
    }
    for a in &asks {
        let _ = out.w.write_all(a);
    }
    if state.is_some() || !asks.is_empty() {
        let _ = out.flush();
    }
    for m in messages {
        // One that can't be encoded costs its own request (the server's timeout), not the others.
        let one = ironrdp_svc::SvcProcessorMessages::<folders::Drives>::new(vec![m]);
        if let Ok(frames) = s.stage.process_svc_processor_messages(one) {
            s.bulk.push(&frames);
        }
    }
}

/// Sends what the clipboard bridge queued: events to the app, PDUs to the server. A clipboard PDU that can't be built
/// is dropped (the clipboard must never end the session); a write failure is a network failure like any other.
async fn clip_flush(s: &mut Session, out: &mut Out) -> Result<(), Fail> {
    use clipboard::Action;
    // The crate's lock and transfer timeouts only advance when driven (R1 B3); this runs at every clipboard event
    // and deadline, never on a timer of its own.
    if let Some(c) = s
        .stage
        .get_svc_processor_mut::<ironrdp_cliprdr::CliprdrClient>()
        && let Ok(messages) = c.drive_timeouts()
        && let Ok(frame) = s.stage.process_svc_processor_messages(messages)
        && !frame.is_empty()
    {
        s.framed
            .write_all(&frame)
            .await
            .map_err(|e| (FailKind::Network, FailPhase::Session, e.to_string()))?;
    }
    let (actions, events) = lock_clip(s).take();
    for e in &events {
        let _ = out.event(e);
    }
    if !events.is_empty() {
        let _ = out.flush();
    }
    for a in actions {
        let Some(c) = s
            .stage
            .get_svc_processor_mut::<ironrdp_cliprdr::CliprdrClient>()
        else {
            break;
        };
        let offer = matches!(a, Action::Advertise(_) | Action::OfferFiles(_));
        let messages = match a {
            Action::Advertise(f) => c.initiate_copy(&f),
            Action::Fetch(id) => c.initiate_paste(id),
            Action::Answer(r) => c.submit_format_data(r),
            Action::RequestContents(r) => c.request_file_contents(r),
            Action::SubmitContents(r) => c.submit_file_contents(r),
            Action::OfferFiles(f) => c.initiate_file_copy(f),
        };
        let Ok(messages) = messages else { continue };
        let Ok(frame) = s.stage.process_svc_processor_messages(messages) else {
            continue;
        };
        if offer {
            lock_clip(s).offers.sent(Instant::now());
        }
        s.framed
            .write_all(&frame)
            .await
            .map_err(|e| (FailKind::Network, FailPhase::Session, e.to_string()))?;
    }
    Ok(())
}

async fn sleep_until(deadline: Option<Instant>) {
    match deadline {
        Some(d) => tokio::time::sleep_until(d.into()).await,
        None => std::future::pending().await,
    }
}

async fn shutdown(s: &mut Session) -> Result<(), Fail> {
    if let Ok(frames) = s.stage.graceful_shutdown() {
        for f in frames {
            if let ActiveStageOutput::ResponseFrame(frame) = f {
                write(&mut s.framed, &frame).await?;
            }
        }
    }
    Ok(())
}

/// The desktop the app asked for: width, height and scale, or several monitors.
enum Wanted {
    One(u16, u16, u16),
    Several(Layout),
}

/// The layout as Display Control has it.
fn monitor_layout(monitors: &[Monitor]) -> ironrdp_core::EncodeResult<DisplayControlMonitorLayout> {
    let mut all = Vec::with_capacity(monitors.len());
    for m in monitors {
        let (w, h, scale) = (u32::from(m.w), u32::from(m.h), u32::from(m.scale));
        let entry = if m.is_primary() {
            MonitorLayoutEntry::new_primary(w, h)?
        } else {
            MonitorLayoutEntry::new_secondary(w, h)?.with_position(m.x, m.y)?
        };
        all.push(
            entry
                .with_orientation(if w < h {
                    MonitorOrientation::Portrait
                } else {
                    MonitorOrientation::Landscape
                })
                .with_desktop_scale_factor(scale)?
                .with_device_scale_factor(DeviceScaleFactor::from_desktop_scale_factor(scale)),
        );
    }
    DisplayControlMonitorLayout::new(&all)
}

/// The request for several monitors. Whatever can't be asked for is a refusal: a wish for monitors never ends the
/// session.
fn monitors_frame<E>(
    fits: bool,
    monitors: &[Monitor],
    encode: impl FnOnce(&DisplayControlMonitorLayout) -> Option<Result<Vec<u8>, E>>,
) -> Option<Vec<u8>> {
    if !fits {
        return None;
    }
    encode(&monitor_layout(monitors).ok()?)?.ok()
}

/// Asks the server for `want`. Given back: it has to wait, the channel isn't open yet. `late`: it won't open any more.
/// A server that can't is reported, for one desktop only once.
async fn resize(
    s: &mut Session,
    want: Wanted,
    late: bool,
    reported: &mut bool,
    out: &mut Out,
) -> Result<Option<Wanted>, Fail> {
    let sent = match &want {
        Wanted::One(w, h, scale) => {
            let (w, h) = MonitorLayoutEntry::adjust_display_size(u32::from(*w), u32::from(*h));
            let scale = u32::from((*scale).clamp(100, 500));
            s.stage.encode_resize(w, h, Some(scale), None)
        }
        Wanted::Several(layout) => match s.stage.display_control_capabilities() {
            None => None,
            // Asked here: IronRDP would leave out the monitors that are too many.
            Some(c) => {
                let (w, h) = layout.size();
                let fits = c.max_num_monitors() as usize >= layout.monitors().len()
                    && c.max_monitor_area() >= u64::from(w) * u64::from(h);
                let ask = |l: &_| s.stage.encode_monitor_layout(l);
                let frame = monitors_frame(fits, layout.monitors(), ask);
                if frame.is_none() {
                    let _ = out.event(&Event::MonitorsUnavailable);
                    let _ = out.flush();
                    return Ok(None);
                }
                frame.map(Ok)
            }
        },
    };
    match sent {
        Some(Ok(frame)) => {
            write(&mut s.framed, &frame).await?;
            Ok(None)
        }
        Some(Err(e)) => Err((FailKind::Protocol, FailPhase::Session, e.to_string())),
        None if !late && s.stage.display_control_ready().is_some() => Ok(Some(want)),
        None => {
            match want {
                Wanted::One(..) if std::mem::replace(reported, true) => {}
                Wanted::One(..) => {
                    let _ = out.event(&Event::ResizeUnavailable);
                }
                Wanted::Several(_) => {
                    let _ = out.event(&Event::MonitorsUnavailable);
                }
            }
            let _ = out.flush();
            Ok(None)
        }
    }
}

async fn set_visible(
    s: &mut Session,
    v: bool,
    visible: &mut bool,
    stale: &mut bool,
    out: &mut Out,
) -> Result<(), Fail> {
    if *visible == v {
        return Ok(());
    }
    *visible = v;
    let (w, h) = (s.image.width(), s.image.height());
    if s.suppress_output_support && w > 0 && h > 0 {
        let pdu = SuppressOutputPdu {
            desktop_rect: v.then(|| InclusiveRectangle {
                left: 0,
                top: 0,
                right: w - 1,
                bottom: h - 1,
            }),
        };
        let mut buf = ironrdp_core::WriteBuf::new();
        s.stage
            .encode_static(&mut buf, ShareDataPdu::SuppressOutput(pdu))
            .map_err(|e| (FailKind::Protocol, FailPhase::Session, e.to_string()))?;
        write(&mut s.framed, buf.filled()).await?;
    }
    if v && *stale {
        *stale = false;
        out.full(&s.image)
            .and_then(|_| out.event(&Event::FrameEnd))
            .and_then(|_| out.flush())
            .map_err(|e| engine_fail(e.to_string()))?;
    }
    Ok(())
}

async fn input(
    s: &mut Session,
    db: &mut Database,
    cmd: Command,
    out: &mut Out,
) -> Result<(), Fail> {
    let events = match cmd {
        Command::Key { scancode, down } => {
            let sc = Scancode::from_u16(scancode);
            db.apply([if down {
                Operation::KeyPressed(sc)
            } else {
                Operation::KeyReleased(sc)
            }])
        }
        Command::Unicode { ch, down } => db.apply([if down {
            Operation::UnicodeKeyPressed(ch)
        } else {
            Operation::UnicodeKeyReleased(ch)
        }]),
        Command::MouseMove { x, y } => {
            let x = x.min(s.image.width().saturating_sub(1));
            let y = y.min(s.image.height().saturating_sub(1));
            db.apply([Operation::MouseMove(MousePosition { x, y })])
        }
        Command::MouseButton { button, down } => {
            let Some(b) = MouseButton::from_idx(usize::from(button)) else {
                return Ok(());
            };
            db.apply([if down {
                Operation::MouseButtonPressed(b)
            } else {
                Operation::MouseButtonReleased(b)
            }])
        }
        Command::Wheel { vertical, units } => {
            db.apply([Operation::WheelRotations(WheelRotations {
                is_vertical: vertical,
                rotation_units: units.clamp(-255, 255),
            })])
        }
        Command::ReleaseAll => db.release_all(),
        Command::SyncLocks { caps, num, scroll } => {
            let mut v = db.apply([]);
            v.push(ironrdp_input::synchronize_event(scroll, num, caps, false));
            v
        }
        _ => return Ok(()),
    };
    if events.is_empty() {
        return Ok(());
    }
    let outputs = s
        .stage
        .process_fastpath_input(&mut s.image, &events)
        .map_err(|e| (FailKind::Protocol, FailPhase::Session, e.to_string()))?;
    for o in outputs {
        if let ActiveStageOutput::ResponseFrame(frame) = o {
            write(&mut s.framed, &frame).await?;
        }
    }
    let _ = out;
    Ok(())
}

/// Tells the app the remote pointer's shape when it changed. Sent at once: a pointer change over a still window
/// comes with no picture update, so waiting for the next frame's flush would leave the old shape showing.
fn pointer_shape(last: &mut Option<PointerShape>, out: &mut Out, shape: PointerShape) {
    if *last != Some(shape) {
        *last = Some(shape);
        let _ = out.event(&Event::Pointer(shape)).and_then(|_| out.flush());
    }
}

async fn process(
    s: &mut Session,
    action: ironrdp_pdu::Action,
    payload: &[u8],
    visible: bool,
    stale: &mut bool,
    out: &mut Out,
) -> Result<Flow, Fail> {
    let received_at = s.framed.last_read_at();
    let outputs = match s.stage.process(&mut s.image, action, payload, received_at) {
        Ok(o) => o,
        Err(e) => {
            // Only on this failure path: a FreeRDP-based server's Server Redirection PDU, which IronRDP refuses
            // (Share Control PDU version set). See `redirect`.
            if action == ironrdp_pdu::Action::X224
                && let Some(pdu) = redirect::decode_versioned_redirection(payload)
            {
                return Ok(Flow::Redirect(Box::new(pdu)));
            }
            let text = format!("{}", e.report());
            return Err((FailKind::Protocol, session_phase(s, &text), text));
        }
    };
    // The pipeline's own checks, the size and memory limits: before any pixel or size leaves the helper.
    check_after_process(s, Instant::now())?;
    if (s.image.width(), s.image.height()) != s.reported {
        // A graphics reset resized the image: at most one DesktopSize per server message, before its rects.
        s.reported = (s.image.width(), s.image.height());
        let _ = out.event(&Event::DesktopSize {
            width: s.reported.0,
            height: s.reported.1,
        });
        if !visible {
            *stale = true;
        }
    }
    let mut drew = false;
    for o in outputs {
        match o {
            ActiveStageOutput::ResponseFrame(frame) => {
                if !frame.is_empty() {
                    write(&mut s.framed, &frame).await?;
                }
            }
            ActiveStageOutput::GraphicsUpdate(region) => {
                if visible {
                    out.rect(&s.image, &region)
                        .map_err(|e| engine_fail(e.to_string()))?;
                    drew = true;
                } else {
                    *stale = true;
                }
            }
            ActiveStageOutput::Terminate(reason) => return Ok(Flow::Closed(reason.description())),
            ActiveStageOutput::DeactivateAll => {
                reactivate(s).await?;
                s.reported = (s.image.width(), s.image.height());
                let _ = out.event(&Event::DesktopSize {
                    width: s.image.width(),
                    height: s.image.height(),
                });
                // The image is new and black. It is not sent: the app keeps the last picture at the new size
                // until the server repaints (RC1 S11.04), and the server is asked to repaint everything now rather
                // than whenever something on the desktop next changes.
                *stale = !visible;
                let (w, h) = s.reported;
                if visible
                    && w > 0
                    && h > 0
                    && let Ok(frames) = s.stage.request_full_redraw(
                        w,
                        h,
                        s.refresh_rect_support,
                        s.suppress_output_support,
                    )
                {
                    for f in frames {
                        write(&mut s.framed, &f).await?;
                    }
                }
            }
            ActiveStageOutput::ServerRedirection(pdu) => return Ok(Flow::Redirect(pdu)),
            ActiveStageOutput::PointerDefault => {
                pointer_shape(&mut s.pointer, out, PointerShape::Arrow)
            }
            ActiveStageOutput::PointerHidden => {
                pointer_shape(&mut s.pointer, out, PointerShape::Hidden)
            }
            ActiveStageOutput::PointerBitmap(p) => {
                let shape = proto::classify_pointer(
                    p.width,
                    p.height,
                    p.hotspot_x,
                    p.hotspot_y,
                    &p.bitmap_data,
                );
                pointer_shape(&mut s.pointer, out, shape);
            }
            _ => {}
        }
    }
    if s.stage.take_bitmap_recovery_request() {
        let (w, h) = (s.image.width(), s.image.height());
        if w > 0
            && h > 0
            && let Ok(frames) =
                s.stage
                    .request_full_redraw(w, h, s.refresh_rect_support, s.suppress_output_support)
        {
            for f in frames {
                write(&mut s.framed, &f).await?;
            }
        }
    }
    if drew {
        out.event(&Event::FrameEnd)
            .and_then(|_| out.flush())
            .map_err(|e| engine_fail(e.to_string()))?;
    }
    Ok(Flow::Continue)
}

/// A session error's phase: the graphics pipeline when the pipeline is on and the error is about graphics (IronRDP's
/// errors carry no channel; the words are its own), else the session.
fn session_phase(s: &Session, text: &str) -> FailPhase {
    const GRAPHICS: &[&str] = &[
        "graphics",
        "surface",
        "egfx",
        "gfx",
        "codec",
        "cache",
        "progressive",
        "planar",
        "remotefx",
        "frame",
    ];
    let t = text.to_ascii_lowercase();
    if s.gfx.is_some() && GRAPHICS.iter().any(|w| t.contains(w)) {
        FailPhase::Gfx
    } else {
        FailPhase::Session
    }
}

/// Adds the graphics pipeline's bounded diagnostics (fixed names and counts) to a failure's details.
fn with_gfx_notes(s: &Session, mut f: Fail) -> Fail {
    if let Some(d) = &s.gfx {
        let d = gfx::lock(d);
        let summary = d.summary();
        let mut notes = Vec::new();
        if !summary.is_empty() {
            notes.push(format!("unhandled graphics PDUs: {summary}"));
        }
        if let Some((w, h)) = d.reset_rejected {
            notes.push(format!("graphics reset to {w}\u{d7}{h} refused"));
        }
        notes.push(format!("graphics resets: {}", d.resets));
        f.2 = format!("{} [{}]", f.2, notes.join("; "));
    }
    f
}

/// More than [`MAX_RESETS`] resets within [`RESET_WINDOW`] (`resets` holds the most recent ones, oldest first).
fn too_many_resets(resets: &std::collections::VecDeque<Instant>, now: Instant) -> bool {
    resets.len() > MAX_RESETS
        && resets
            .front()
            .is_some_and(|first| now.duration_since(*first) < RESET_WINDOW)
}

/// Rules checked after every server message (RDP_TLS_GFX_R1 B-1, B-2, B-4).
fn check_after_process(s: &mut Session, now: Instant) -> Result<(), Fail> {
    let gfx_fail = |m: String| (FailKind::GraphicsPipeline, FailPhase::Gfx, m);
    if let Some(diag) = &s.gfx {
        let (avc, resets, opens) = {
            let d = gfx::lock(diag);
            (d.avc_seen, d.resets, d.opens)
        };
        if opens != s.gfx_opens_seen {
            // The server opened the graphics channel again: its new capability confirm is checked like the first.
            s.gfx_opens_seen = opens;
            s.gfx_confirm_checked = false;
        }
        if avc {
            return Err(gfx_fail(
                "the server sent H.264 (AVC) frames although MyXterm told it H.264 is disabled"
                    .into(),
            ));
        }
        if !s.gfx_confirm_checked
            && let Some(p) = s.stage.get_dvc::<GraphicsPipelineClient>()
        {
            if let Some(problem) = gfx::confirm_problem(p.processor()) {
                return Err(gfx_fail(problem));
            }
            s.gfx_confirm_checked = p.processor().is_active();
        }
        // New resets since the last message, each at `now`; the last MAX_RESETS + 1 are kept.
        for _ in s.resets_seen..resets {
            s.resets.push_back(now);
            if s.resets.len() > MAX_RESETS + 1 {
                s.resets.pop_front();
            }
        }
        s.resets_seen = resets;
        if too_many_resets(&s.resets, now) {
            return Err(gfx_fail(format!(
                "the server reset the graphics output more than {MAX_RESETS} times in a second"
            )));
        }
    }
    let (w, h) = (s.image.width(), s.image.height());
    if (w, h) != s.reported {
        check_size(w, h).map_err(|e| {
            gfx_fail(format!(
                "the server set a desktop size beyond MyXterm's limits: {e}"
            ))
        })?;
    }
    if ALLOC.budget().peak() > SOFT_LIMIT {
        return Err((
            FailKind::MemoryLimit,
            FailPhase::Engine,
            format!("the RDP engine used more than {} MiB", SOFT_LIMIT >> 20),
        ));
    }
    Ok(())
}

/// Deactivation-Reactivation Sequence (MS-RDPBCGR 1.3.1.3): servers run it after a Display Control resize.
async fn reactivate(s: &mut Session) -> Result<(), Fail> {
    use ironrdp_connector::connection_activation::ConnectionActivationState;
    let mut seq = s.activation.create();
    let mut buf = ironrdp_core::WriteBuf::new();
    loop {
        let written = tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            ironrdp_async::single_sequence_step_read(&mut s.framed, &mut seq, &mut buf),
        )
        .await
        .map_err(|_| {
            (
                FailKind::Network,
                FailPhase::Capabilities,
                "timed out while the server resized".to_string(),
            )
        })?
        .map_err(|e| {
            (
                FailKind::Protocol,
                FailPhase::Capabilities,
                format!("{}", e.report()),
            )
        })?;
        if written.size().is_some() {
            write(&mut s.framed, buf.filled()).await?;
        }
        match seq.connection_activation_state() {
            ConnectionActivationState::Finalized {
                desktop_size,
                share_id,
                static_channel_chunk_size,
                enable_server_pointer: _,
                pointer_software_rendering: _,
                refresh_rect_support,
                suppress_output_support,
                ..
            } => {
                check_size(desktop_size.width, desktop_size.height)
                    .map_err(|e| (FailKind::Protocol, FailPhase::Capabilities, e.to_string()))?;
                s.image =
                    DecodedImage::new(PixelFormat::BgrA32, desktop_size.width, desktop_size.height);
                if !s.stage.reactivate(
                    seq.io_channel_id(),
                    seq.user_channel_id(),
                    share_id,
                    SERVER_POINTER,
                    false,
                    static_channel_chunk_size,
                ) {
                    return Err((
                        FailKind::Protocol,
                        FailPhase::Capabilities,
                        "invalid channel chunk size".into(),
                    ));
                }
                s.refresh_rect_support = refresh_rect_support;
                s.suppress_output_support = suppress_output_support;
                return Ok(());
            }
            ConnectionActivationState::Redirected { .. } => {
                return Err((
                    FailKind::Protocol,
                    FailPhase::Capabilities,
                    "the server redirected the session to another computer".into(),
                ));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ironrdp_connector::ConnectorErrorExt as _;

    /// A writer the test can read while `Out` still holds it.
    #[derive(Clone, Default)]
    struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// BUG-139: a pointer change over a still window comes with no picture update, so it must reach the app at once
    /// instead of waiting in the buffer for the next frame (seen on the lab: the shape lagged by several moves).
    /// PROTO-105: what the encoder refuses is a refusal of the monitors, not the end of the session.
    #[test]
    fn monitors_that_cant_be_asked_for_are_refused() {
        let m = |x, w| Monitor {
            x,
            y: 0,
            w,
            h: 1080,
            scale: 100,
        };
        let sent = |_: &DisplayControlMonitorLayout| Some(Ok::<_, ()>(vec![1]));
        let good = [m(0, 1920), m(1920, 1920)];
        assert_eq!(monitors_frame(true, &good, sent), Some(vec![1]));
        assert_eq!(monitors_frame(false, &good, sent), None);
        assert_eq!(monitors_frame(true, &good, |_| Some(Err(()))), None);
        assert_eq!(monitors_frame(true, &good, |_| None::<Result<_, ()>>), None);
        assert_eq!(
            monitors_frame(true, &[m(0, 1921), m(1921, 1920)], sent),
            None
        );
        assert_eq!(monitors_frame(true, &[m(1920, 1920)], sent), None);
    }

    #[test]
    fn a_pointer_change_reaches_the_app_without_a_frame() {
        let sink = Shared::default();
        let mut out = Out {
            w: BufWriter::with_capacity(256 << 10, Box::new(sink.clone())),
        };
        let mut last = None;
        pointer_shape(&mut last, &mut out, PointerShape::ResizeLeftRight);
        let sent = sink.0.lock().unwrap().clone();
        assert_eq!(
            sent,
            Event::Pointer(PointerShape::ResizeLeftRight)
                .encode()
                .to_vec()
        );
        // The same shape again sends nothing.
        pointer_shape(&mut last, &mut out, PointerShape::ResizeLeftRight);
        assert_eq!(sink.0.lock().unwrap().len(), sent.len());
    }

    fn req(policy: NlaPolicy) -> ConnectRequest {
        ConnectRequest {
            address_host: "127.0.0.1".into(),
            address_port: 3389,
            server_name: "h".into(),
            width: 1024,
            height: 768,
            scale: 100,
            policy,
            pin: None,
            username: "LAB\\alice".into(),
            domain: String::new(),
            legacy_graphics: false,
            clipboard: myxterm_rdp::proto::ClipboardMode::Text,
            folders: Vec::new(),
            sound: myxterm_rdp::proto::SoundMode::Off,
            gateway: None,
        }
    }

    #[test]
    fn an_ultimatum_during_setup_means_the_server_wants_gfx_only_with_legacy_graphics() {
        use ironrdp_pdu::mcs::{DisconnectProviderUltimatum, DisconnectReason, McsMessage};
        use ironrdp_pdu::x224::X224;
        // What GNOME Remote Desktop sends, decoded exactly where the connector decodes it.
        let bytes = ironrdp_core::encode_vec(&X224(McsMessage::DisconnectProviderUltimatum(
            DisconnectProviderUltimatum::from_reason(DisconnectReason::ProviderInitiated),
        )))
        .unwrap();
        let Err(err) = ironrdp_pdu::mcs::decode_send_data_indication(&bytes) else {
            panic!("an ultimatum is not a send-data indication");
        };
        let e = ironrdp_connector::ConnectorError::decode(err);
        let (kind, phase, text) = connector_fail(&e, FailPhase::Capabilities, true);
        assert_eq!(kind, FailKind::GraphicsPipelineRequired);
        assert_eq!(phase, FailPhase::Capabilities);
        assert!(text.contains("disconnect provider ultimatum"), "{text}");
        // With the graphics pipeline advertised, the same hang-up is not that verdict.
        let (kind, _, _) = connector_fail(&e, FailPhase::Capabilities, false);
        assert_eq!(kind, FailKind::Protocol);
        // Any other decode failure stays a protocol error.
        let Err(other) = ironrdp_pdu::mcs::decode_send_data_indication(&[0x03, 0x00, 0x00, 0x04])
        else {
            panic!("four bytes are no PDU");
        };
        let (kind, _, _) = connector_fail(
            &ironrdp_connector::ConnectorError::decode(other),
            FailPhase::Capabilities,
            true,
        );
        assert_eq!(kind, FailKind::Protocol);
    }

    /// An X.224 Connection Confirm (TPKT + X.224 CC + RDP_NEG_RSP / RDP_NEG_FAILURE, MS-RDPBCGR 2.2.1.2).
    fn confirm_bytes(neg_type: u8, value: u32) -> Vec<u8> {
        let mut v = vec![0x03, 0x00, 0x00, 0x13, 0x0E, 0xD0, 0, 0, 0x12, 0x34, 0x00];
        v.extend_from_slice(&[neg_type, 0x00, 0x08, 0x00]);
        v.extend_from_slice(&value.to_le_bytes());
        v
    }

    fn confirm(protocol: u32) -> Vec<u8> {
        confirm_bytes(0x02, protocol)
    }

    fn failure(code: u32) -> Vec<u8> {
        confirm_bytes(0x03, code)
    }

    /// The negotiation matrix at the engine's entry point (the confirm bytes the server sends), RDP_TLS_GFX_R1 A-4.
    #[test]
    fn the_server_selection_is_decided_before_tls() {
        use negotiation::*;
        let ok = |p, sel| check_confirm(&confirm(sel), p).map_err(|f| (f.0, f.1));
        assert_eq!(ok(NlaPolicy::Require, PROTOCOL_HYBRID), Ok(Path::Nla));
        assert_eq!(ok(NlaPolicy::Require, PROTOCOL_HYBRID_EX), Ok(Path::Nla));
        assert_eq!(ok(NlaPolicy::Prefer, PROTOCOL_HYBRID_EX), Ok(Path::Nla));
        assert_eq!(ok(NlaPolicy::Prefer, PROTOCOL_SSL), Ok(Path::Tls));
        assert_eq!(
            ok(NlaPolicy::Require, PROTOCOL_SSL),
            Err((FailKind::NlaNotOffered, FailPhase::X224))
        );
        for p in [NlaPolicy::Require, NlaPolicy::Prefer] {
            assert_eq!(
                ok(p, PROTOCOL_RDP),
                Err((FailKind::StandardSecurityOnly, FailPhase::X224))
            );
            for sel in [
                PROTOCOL_SSL | PROTOCOL_HYBRID,
                PROTOCOL_RDSTLS,
                PROTOCOL_RDSAAD,
                0x40,
            ] {
                assert_eq!(
                    ok(p, sel),
                    Err((FailKind::UnsupportedSecurity, FailPhase::X224)),
                    "{sel:#x}"
                );
            }
        }
        // The card names what the server selected.
        let f = check_confirm(&confirm(PROTOCOL_SSL), NlaPolicy::Require).unwrap_err();
        assert!(f.2.contains("PROTOCOL_SSL"), "{}", f.2);
        let f = check_confirm(&confirm(PROTOCOL_RDP), NlaPolicy::Prefer).unwrap_err();
        assert!(f.2.contains("PROTOCOL_RDP"), "{}", f.2);
        // RDP Negotiation Failures.
        let fail = |code| {
            check_confirm(&failure(code), NlaPolicy::Prefer)
                .unwrap_err()
                .0
        };
        assert_eq!(fail(0x02), FailKind::StandardSecurityOnly); // SSL_NOT_ALLOWED_BY_SERVER
        assert_eq!(fail(0x01), FailKind::NlaNotOffered); // SSL_REQUIRED_BY_SERVER
        assert_eq!(fail(0x05), FailKind::UnsupportedSecurity); // HYBRID_REQUIRED_BY_SERVER
        // Garbage.
        assert_eq!(
            check_confirm(&[0x03, 0, 0, 4], NlaPolicy::Prefer)
                .unwrap_err()
                .1,
            FailPhase::X224
        );
    }

    #[test]
    fn the_request_offers_exactly_what_the_policy_says_and_gfx_unless_legacy() {
        use negotiation::*;
        for policy in [NlaPolicy::Require, NlaPolicy::Prefer] {
            let cfg = connector_config(&req(policy)).unwrap();
            let mut offered = 0;
            if cfg.enable_tls {
                offered |= PROTOCOL_SSL;
            }
            if cfg.enable_credssp {
                offered |= PROTOCOL_HYBRID | PROTOCOL_HYBRID_EX;
            }
            assert_eq!(offered, requested(policy), "{policy:?}");
            assert!(!cfg.enable_standard_rdp_security);
            assert!(cfg.support_dyn_vc_gfx_protocol, "GFX advertised by default");
            assert_eq!(cfg.bitmap.as_ref().map(|b| b.color_depth), Some(32));
        }
        let cfg = connector_config(&req(NlaPolicy::Standard)).unwrap();
        assert!(!cfg.enable_tls && !cfg.enable_credssp);
        assert!(cfg.enable_standard_rdp_security);
        for (desktop, device) in [(100, 100), (150, 140), (250, 180)] {
            let mut r = req(NlaPolicy::Prefer);
            r.scale = desktop;
            let cfg = connector_config(&r).unwrap();
            assert_eq!(cfg.desktop_scale_factor, u32::from(desktop));
            assert_eq!(cfg.device_scale_factor, Some(device));
        }
        let mut r = req(NlaPolicy::Prefer);
        r.legacy_graphics = true;
        assert!(!connector_config(&r).unwrap().support_dyn_vc_gfx_protocol);
    }

    #[test]
    fn a_failing_random_source_ends_the_connection() {
        assert_eq!(
            nonce_from(|_| Err(())).map_err(|e| e.0),
            Err(FailKind::Engine)
        );
        assert_eq!(
            nonce_from(|b| {
                b.copy_from_slice(&7u64.to_le_bytes());
                Ok(())
            })
            .ok(),
            Some(7)
        );
    }

    /// BUG-070: once the app's Disconnect has been read from stdin, the commands still queued in front of it (a
    /// paste the server was slow to take) are dropped, not typed; the Disconnect itself is acted on.
    #[test]
    fn input_queued_in_front_of_a_disconnect_is_dropped() {
        let (tx, mut rx) = mpsc::channel::<Command>(COMMAND_QUEUE);
        let paste = |i: u32| Command::Unicode {
            ch: char::from_u32(u32::from(b'a') + i % 26).unwrap(),
            down: i.is_multiple_of(2),
        };
        let acted = |rx: &mut mpsc::Receiver<Command>, disconnecting: bool| {
            let mut acted = Vec::new();
            while let Ok(c) = rx.try_recv() {
                if !superseded(&c, disconnecting) {
                    acted.push(c);
                }
            }
            acted
        };
        // Before a Disconnect everything is acted on.
        for i in 0..10 {
            assert!(forward_within(&tx, paste(i), Duration::ZERO));
        }
        assert_eq!(acted(&mut rx, false).len(), 10);
        // A full queue of typing, then the Disconnect is read from stdin while the queue is still full.
        for i in 0..COMMAND_QUEUE as u32 - 1 {
            assert!(forward_within(&tx, paste(i), Duration::ZERO));
        }
        // (The stdin thread sets the flag before it queues the Disconnect: myxterm-helper's tests.)
        assert!(forward_within(&tx, Command::Disconnect, Duration::ZERO));
        let left = acted(&mut rx, true);
        assert!(matches!(left[..], [Command::Disconnect]), "{left:?}");
    }

    #[test]
    fn the_memory_ceiling_holds_from_the_first_allocation() {
        // Set by the allocator's constructor, not by a call in main that could come too late or be forgotten.
        assert_eq!(ALLOC.budget().limit(), HARD_LIMIT);
        // Other test threads allocate and free concurrently: only the high-water mark is certain.
        let v = vec![1u8; 8 << 20];
        assert!(ALLOC.budget().peak() >= 8 << 20);
        assert_eq!(v[v.len() - 1], 1);
    }

    #[test]
    fn a_full_command_queue_never_blocks_the_stdin_thread() {
        let (tx, _rx) = mpsc::channel::<Command>(1);
        assert!(forward_within(&tx, Command::ReleaseAll, Duration::ZERO));
        // Full and nothing draining: gives up (the session ends) instead of blocking.
        let started = std::time::Instant::now();
        assert!(!forward_within(
            &tx,
            Command::ReleaseAll,
            Duration::from_millis(50)
        ));
        assert!(started.elapsed() < Duration::from_secs(1));
        // Closed: false at once.
        drop(_rx);
        assert!(!forward_within(
            &tx,
            Command::ReleaseAll,
            Duration::from_secs(5)
        ));
    }

    #[test]
    fn the_session_keeps_no_password_for_reactivation() {
        let mut cfg = connector_config(&req(NlaPolicy::Require)).unwrap();
        // What the connection sequence gets once the certificate is verified.
        cfg.credentials = Credentials::UsernamePassword {
            username: "LAB\\alice".into(),
            password: "s3cret-for-credssp".into(),
        };
        cfg.autologon = true;
        // What the activation factory (kept for the whole session) gets.
        let kept = password_free(&cfg);
        match &kept.credentials {
            Credentials::UsernamePassword { username, password } => {
                assert_eq!(username, "LAB\\alice");
                assert!(password.is_empty());
            }
            other => panic!("{other:?}"),
        }
        assert!(!kept.autologon);
        assert!(!format!("{kept:?}").contains("s3cret-for-credssp"));
    }

    #[test]
    fn a_fresh_configuration_has_no_password_and_no_autologon() {
        for p in [NlaPolicy::Require, NlaPolicy::Prefer] {
            let cfg = connector_config(&req(p)).unwrap();
            assert!(matches!(
                &cfg.credentials,
                Credentials::UsernamePassword { password, .. } if password.is_empty()
            ));
            assert!(!cfg.autologon);
        }
    }

    #[test]
    fn graphics_resets_are_rate_limited() {
        let t0 = Instant::now();
        let mut q = std::collections::VecDeque::new();
        for i in 0..MAX_RESETS {
            q.push_back(t0 + Duration::from_millis(i as u64));
        }
        assert!(!too_many_resets(&q, t0 + Duration::from_millis(10)));
        q.push_back(t0 + Duration::from_millis(20));
        assert!(too_many_resets(&q, t0 + Duration::from_millis(20)));
        // The same count spread over more than a second is fine.
        assert!(!too_many_resets(&q, t0 + Duration::from_secs(2)));
    }

    #[test]
    fn connect_time_auto_detection_is_answered_during_a_handover() {
        use ironrdp_pdu::rdp::autodetect::{AutoDetectRequest as Q, AutoDetectResponse as A};
        let mut a = AutoDetect::default();
        let t0 = Instant::now();
        assert_eq!(
            a.answer(
                Q::RttRequest {
                    sequence_number: 3,
                    request_type: 0x1001
                },
                t0
            )
            .map(|r| r.response),
            Some(A::RttResponse { sequence_number: 3 })
        );
        assert!(
            a.answer(
                Q::BandwidthMeasureStart {
                    sequence_number: 4,
                    request_type: 0x1014
                },
                t0
            )
            .is_none()
        );
        assert!(
            a.answer(
                Q::BandwidthMeasurePayload {
                    sequence_number: 5,
                    payload: vec![0; 100]
                },
                t0
            )
            .is_none()
        );
        match a
            .answer(
                Q::BandwidthMeasureStop {
                    sequence_number: 6,
                    request_type: 0x002B,
                    payload: None,
                },
                t0 + Duration::from_millis(20),
            )
            .map(|r| r.response)
        {
            Some(A::BandwidthMeasureResults {
                sequence_number,
                response_type,
                time_delta_ms,
                byte_count,
            }) => {
                assert_eq!((sequence_number, response_type), (6, 0x0003));
                assert_eq!(time_delta_ms, 20);
                assert_eq!(byte_count, 108);
            }
            other => panic!("{other:?}"),
        }
    }

    /// The H.264 hook stays a hook: no OpenH264 in the helper's dependency graph (owner's licensing decision).
    #[test]
    fn no_h264_library_is_in_the_lockfile() {
        let lock = include_str!("../Cargo.lock");
        assert!(lock.contains("name = \"ironrdp-egfx\""));
        assert!(
            !lock.contains("name = \"openh264"),
            "openh264 must not be a dependency"
        );
    }
}
