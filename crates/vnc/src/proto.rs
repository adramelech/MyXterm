//! The VNC helper's pipe message set, version [`VERSION`] (ADR-0014 point 4, design gate VNC-ENGINE-R3).
//!
//! Framing is the shared one (`u32 len | u8 tag | payload`, little-endian). Differences from RDP's set, on purpose:
//! - `Hello`/`HelloAck` carry `version u16` **and** [`MAGIC`], so neither helper decodes the other's hello;
//! - text that came from the server (the desktop name, a refusal reason, certificate fields) travels as bytes and is
//!   escaped and capped while it is decoded ([`ServerText`], [`cert`]): the UI never sees a raw server string, and
//!   a Latin-1 desktop name does not end the session;
//! - failures carry a kind and fixed numbers; the app picks every card and every offer from those, never from text;
//! - credentials are decoded straight into zeroizing storage and encoded with their exact capacity, so no copy of a
//!   password is left in a grown buffer;
//! - version 2 adds the relayed transport (ADR-0014 point 13): for a tunnelled session the app relays the server's
//!   bytes as `Wire` frames with a credit window each way ([`WIRE`]), and the request carries no address;
//! - version 3 adds clipboard text (ADR-0014 point 16): the request's clipboard mode, `CutText` both ways, each
//!   checked on decode by the other side ([`crate::clipboard`]);
//! - version 4 adds the extended clipboard (UTF-8): the wire of a `CutText` command, `ClipRequest`, the server's
//!   caps as they concern this tab, clipboard news without text, and the end of an unanswered offer.

pub use crate::clipboard::{
    LocalText, Mode as ClipboardMode, RemoteClip, RemoteText, ServerCaps, Wire,
};
use myxterm_remote_display::pipe::{DecodeError, MAX_STRING, Reader, Writer};
use myxterm_tlstrust::CertInfo;
use zeroize::Zeroizing;

/// Pipe version both sides must agree on.
pub const VERSION: u16 = 4;
/// "VNC1": tells a VNC hello from an RDP one (RDP's hello has no magic).
pub const MAGIC: u32 = 0x564E_4331;
/// Largest desktop side the helper accepts (the app's framebuffer cap).
pub const MAX_SIDE: u16 = 8192;
/// Largest desktop in pixels (the app's framebuffer cap: 8192 x 4320).
pub const MAX_PIXELS: u32 = 8192 * 4320;
/// The default pixel budget of a session: 3840 x 2160 in total, any shape (two 2560x1440 monitors fit).
pub const DEFAULT_MAX_PIXELS: u32 = 3840 * 2160;
/// Longest user name or password, in bytes (the RFB core's cap): longer is refused, never cut.
pub const MAX_CREDENTIAL: usize = 1024;
/// Server text shown in MyXterm's cards: at most this many characters after escaping (then "…").
pub const SERVER_TEXT_CAP: usize = 300;
/// Most server or client bytes in one wire frame.
pub const MAX_WIRE: u32 = 16 << 10;
/// Server → helper credit window (the app sends at most this much un-acked).
pub const WIRE_WINDOW_IN: u32 = 1 << 20;
/// Helper → server credit window (the helper sends at most this much un-acked).
pub const WIRE_WINDOW_OUT: u32 = 64 << 10;

// Each window holds at least four of the largest frames (acks come at a quarter).
const _: () = assert!(WIRE_WINDOW_IN >= 4 * MAX_WIRE && WIRE_WINDOW_OUT >= 4 * MAX_WIRE);

/// The wire messages for the shared relay (review VNC-TUNNEL-R1 M1).
pub const WIRE: myxterm_remote_display::relay::WireSpec = myxterm_remote_display::relay::WireSpec {
    data_cmd: tag::WIRE,
    ack_cmd: tag::WIRE_ACK,
    end_cmd: tag::WIRE_END,
    data_event: tag::WIRE_EVENT,
    ack_event: tag::WIRE_ACK_EVENT,
    max: MAX_WIRE,
    window_in: WIRE_WINDOW_IN,
    window_out: WIRE_WINDOW_OUT,
};

/// Which security choices a connection may make (the app computes it: policy ∩ downgrade record; ADR points 6-7).
/// Bit `n` = [`Auth`] with code `n`. Unknown bits are refused by both sides: a new security type (phase 1b's Apple
/// DH) is a pipe version change, which is fine because the app and the helper ship together.
pub mod allowed {
    pub const NONE: u32 = 1 << 0;
    pub const VNC_AUTH: u32 = 1 << 1;
    pub const X509_NONE: u32 = 1 << 2;
    pub const X509_VNC: u32 = 1 << 3;
    pub const X509_PLAIN: u32 = 1 << 4;
    /// Every choice that runs inside TLS.
    pub const TLS: u32 = X509_NONE | X509_VNC | X509_PLAIN;
    /// Every bit defined in this version.
    pub const ALL: u32 = NONE | VNC_AUTH | TLS;
}

pub mod tag {
    pub const HELLO: u8 = 0x01;
    pub const CONNECT: u8 = 0x02;
    pub const GO: u8 = 0x03;
    pub const CREDENTIALS: u8 = 0x04;
    pub const KEY: u8 = 0x10;
    pub const POINTER: u8 = 0x11;
    pub const RELEASE_ALL: u8 = 0x12;
    pub const CUT_TEXT: u8 = 0x13;
    pub const CLIP_REQUEST: u8 = 0x14;
    pub const VISIBLE: u8 = 0x20;
    pub const REFRESH: u8 = 0x21;
    pub const DISCONNECT: u8 = 0x30;
    pub const WIRE: u8 = 0x40;
    pub const WIRE_ACK: u8 = 0x41;
    pub const WIRE_END: u8 = 0x42;

    pub const HELLO_ACK: u8 = 0x81;
    pub const STAGE: u8 = 0x82;
    pub const SECURITY: u8 = 0x83;
    pub const TLS_SUBTYPE: u8 = 0x84;
    pub const CERT_UNTRUSTED: u8 = 0x85;
    pub const CERT_CHANGED: u8 = 0x86;
    pub const TLS_VERIFIED: u8 = 0x87;
    pub const NEED_PASSWORD: u8 = 0x88;
    pub const CONNECTED: u8 = 0x89;
    pub const RESIZE: u8 = 0x8A;
    pub const RECT: u8 = 0x8B;
    pub const FRAME_END: u8 = 0x8C;
    pub const BELL: u8 = 0x8D;
    pub const CUT_TEXT_DROPPED: u8 = 0x8E;
    pub const REFRESHED: u8 = 0x8F;
    pub const CLOSED: u8 = 0x90;
    pub const FAILED: u8 = 0x91;
    pub const SERVER_CUT_TEXT: u8 = 0x92;
    pub const REMOTE_CLIPBOARD: u8 = 0x93;
    pub const CLIPBOARD_CAPS: u8 = 0x94;
    pub const CLIP_OFFER_LAPSED: u8 = 0x95;
    pub const WIRE_EVENT: u8 = 0xA0;
    pub const WIRE_ACK_EVENT: u8 = 0xA1;
}

/// RFB security type numbers the app reasons about.
pub mod security {
    pub const NONE: u8 = 1;
    pub const VNC_AUTH: u8 = 2;
    pub const VENCRYPT: u8 = 19;
    /// macOS Screen Sharing (phase 1b).
    pub const APPLE_DH: u8 = 30;
    /// VeNCrypt X.509 subtypes.
    pub const X509_NONE: u32 = 260;
    pub const X509_VNC: u32 = 261;
    pub const X509_PLAIN: u32 = 262;
}

/// How the helper reaches the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    /// The helper dials `host:port` itself.
    Tcp,
    /// The app relays the server's bytes as wire frames (an `ssh -W` child of the app): the helper never dials and
    /// never learns the address; `host` is empty and `port` 0.
    Relay,
}

/// The connect request: everything the helper needs, nothing it does not (no session name, no credentials).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub transport: Transport,
    /// Where to dial ([`Transport::Tcp`]); empty for [`Transport::Relay`].
    pub host: String,
    pub port: u16,
    /// The name the certificate must carry (the session's host, also when a tunnel dials elsewhere).
    pub tls_name: String,
    /// [`allowed`] bits.
    pub allowed: u32,
    pub max_width: u16,
    pub max_height: u16,
    pub max_pixels: u32,
    /// SHA-256 of the pinned certificate: TLS is then required ([`allowed`] ⊆ TLS).
    pub pin: Option<[u8; 32]>,
    /// Off: the helper drops server text ([`Event::CutTextDropped`]) and takes none to send.
    pub clipboard: ClipboardMode,
}

impl Request {
    /// The rules both sides enforce before anything is dialled.
    pub fn check(&self) -> Result<(), &'static str> {
        match self.transport {
            Transport::Tcp => {
                if self.host.is_empty() {
                    return Err("no host");
                }
                if self.port == 0 {
                    return Err("no port");
                }
            }
            // A relayed request carries no address: the helper must not be able to dial anything.
            Transport::Relay => {
                if !self.host.is_empty() || self.port != 0 {
                    return Err("an address on a relayed request");
                }
            }
        }
        if self.tls_name.is_empty() {
            return Err("no host");
        }
        if self.host.len() > MAX_STRING || self.tls_name.len() > MAX_STRING {
            return Err("host too long");
        }
        if self.allowed == 0 || self.allowed & !allowed::ALL != 0 {
            return Err("bad allowed set");
        }
        if self.pin.is_some() && self.allowed & !allowed::TLS != 0 {
            return Err("a pinned certificate needs TLS");
        }
        if self.max_width == 0
            || self.max_height == 0
            || self.max_width > MAX_SIDE
            || self.max_height > MAX_SIDE
        {
            return Err("bad size cap");
        }
        if self.max_pixels == 0 || self.max_pixels > MAX_PIXELS {
            return Err("bad pixel cap");
        }
        Ok(())
    }

    /// Whether a `width` x `height` desktop fits this request's caps.
    pub fn fits(&self, width: u16, height: u16) -> bool {
        width > 0
            && height > 0
            && width <= self.max_width
            && height <= self.max_height
            && u32::from(width) * u32::from(height) <= self.max_pixels
    }
}

/// A user name or password on its way to the helper: zeroized on drop, never printed, at most
/// [`MAX_CREDENTIAL`] bytes.
#[derive(PartialEq, Eq)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// `None` when it is longer than [`MAX_CREDENTIAL`] bytes (the card refuses it; nothing is cut).
    pub fn new(s: Zeroizing<String>) -> Option<Secret> {
        (s.len() <= MAX_CREDENTIAL).then_some(Secret(s))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// App → helper.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Hello,
    Connect(Box<Request>),
    /// Proceed with the security choice reported in [`Event::Security`] (its nonce).
    Go {
        nonce: u64,
    },
    /// The answer to [`Event::NeedPassword`] (its nonce); `user` only for [`CredentialKind::UserPassword`].
    Credentials {
        nonce: u64,
        user: Option<Secret>,
        password: Secret,
    },
    Key {
        keysym: u32,
        down: bool,
    },
    Pointer {
        buttons: u8,
        x: u16,
        y: u16,
    },
    /// Key-ups for every held key and a button release.
    ReleaseAll,
    /// The tab was hidden or shown. Showing starts a new epoch (one more than the last shown).
    Visible {
        shown: bool,
        epoch: u32,
    },
    /// A full screen update, asked for by the user.
    Refresh,
    Disconnect,
    /// [`Transport::Relay`]: 1..=[`MAX_WIRE`] server bytes.
    Wire(Vec<u8>),
    /// [`Transport::Relay`]: this many of the helper's bytes were written towards the server.
    WireAck {
        bytes: u32,
    },
    /// [`Transport::Relay`]: the server side ended and the app found it clean (after at least one server byte).
    WireEnd,
    /// Clipboard text for the server, only with [`ClipboardMode::Text`]; the helper writes it before any command
    /// queued after it (a paste chord's keys). [`Wire::Classic`]: ClientCutText, every character Latin-1.
    /// [`Wire::Extended`]: a provide or a notify, as [`crate::clipboard::route`] says for the server's caps.
    CutText {
        wire: Wire,
        text: LocalText,
    },
    /// Ask the server for its clipboard text (after it said it holds some, [`RemoteClip::Available`]).
    ClipRequest,
}

/// Where the handshake is (the Connecting card).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    Connecting,
    Negotiating,
    Tls,
    Authenticating,
    Initializing,
}

/// The security a connection ended up with; its code is its [`allowed`] bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    None,
    VncAuth,
    X509None,
    X509Vnc,
    X509Plain,
}

impl Auth {
    pub fn code(self) -> u8 {
        match self {
            Auth::None => 0,
            Auth::VncAuth => 1,
            Auth::X509None => 2,
            Auth::X509Vnc => 3,
            Auth::X509Plain => 4,
        }
    }

    pub fn from_code(c: u8) -> Option<Auth> {
        Some(match c {
            0 => Auth::None,
            1 => Auth::VncAuth,
            2 => Auth::X509None,
            3 => Auth::X509Vnc,
            4 => Auth::X509Plain,
            _ => return None,
        })
    }

    /// Its [`allowed`] bit.
    pub fn bit(self) -> u32 {
        1 << self.code()
    }

    pub fn is_tls(self) -> bool {
        self.bit() & allowed::TLS != 0
    }

    /// What the server asks for: a password (VNC auth, X509Vnc), a user and a password (X509Plain), or nothing.
    pub fn credentials(self) -> Option<CredentialKind> {
        match self {
            Auth::VncAuth | Auth::X509Vnc => Some(CredentialKind::Password),
            Auth::X509Plain => Some(CredentialKind::UserPassword),
            Auth::None | Auth::X509None => None,
        }
    }

    /// The X.509 subtype for a VeNCrypt choice.
    pub fn from_subtype(subtype: u32) -> Option<Auth> {
        Some(match subtype {
            security::X509_NONE => Auth::X509None,
            security::X509_VNC => Auth::X509Vnc,
            security::X509_PLAIN => Auth::X509Plain,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialKind {
    Password,
    UserPassword,
}

/// The security types a server offered, all 256 of them (lossless: the cards for types MyXterm does not speak, such
/// as "only Apple DH", need no new message).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Offered(pub [u8; 32]);

impl Offered {
    pub fn from_types(types: &[u8]) -> Offered {
        let mut b = [0u8; 32];
        for &t in types {
            b[usize::from(t / 8)] |= 1 << (t % 8);
        }
        Offered(b)
    }

    pub fn contains(&self, t: u8) -> bool {
        self.0[usize::from(t / 8)] & (1 << (t % 8)) != 0
    }

    pub fn count(&self) -> u32 {
        self.0.iter().map(|b| b.count_ones()).sum()
    }
}

impl std::fmt::Debug for Offered {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let types: Vec<u8> = (0..=255u8).filter(|&t| self.contains(t)).collect();
        write!(f, "Offered{types:?}")
    }
}

/// Why the server ended a connected session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    /// The server closed the connection (VM powered off, user logged out, server stopped).
    Server,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailPhase {
    Connect,
    Version,
    Negotiate,
    Tls,
    Auth,
    Init,
    Session,
    Engine,
}

/// What failed. The numbers each kind carries are documented on it; all others are zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailKind {
    /// n0: [`NetError`] code.
    Network,
    /// n0: [`TimeoutAt`] code.
    Timeout,
    /// n0: 1 when the server spoke SSH.
    NotRfb,
    /// n0: major, n1: minor.
    UnsupportedVersion,
    /// The version the server speaks cannot carry any allowed choice (VeNCrypt needs 3.8). n0: minor.
    VersionCannotMeetPolicy,
    /// n0..n7: the offered types (256 bits, as [`Offered`]), n8: minor version.
    NoAllowedType,
    /// n0..n7: the offered subtypes 256..=511 as bits, n8: subtype list was empty (1).
    VeNCryptNoX509,
    /// The server refused before authentication; its reason is the detail text.
    Refused,
    /// n0: 1 when the server says too many attempts; its reason (if any) is the detail text.
    AuthFailed,
    /// The server sent plaintext after agreeing to TLS.
    BytesBeforeTls,
    /// n0: [`TlsError`] code.
    Tls,
    /// n0: width, n1: height.
    DesktopTooLarge,
    DesktopEmpty,
    /// n0: the core's error code (crate `myxterm-rfb`, mapped by the engine; every core error has one).
    Protocol,
    /// A shown tab's full update brought no byte in time.
    RefreshTimeout,
    /// The server stopped reading what MyXterm sends.
    Stalled,
    /// n0: the limit in MiB.
    MemoryLimit,
    /// The credentials did not have the shape the server asked for.
    CredentialShape,
    /// n0: [`EngineError`] code.
    Engine,
    /// The server sent bytes while MyXterm waited for the user. n0: [`TimeoutAt`] code of the wait.
    UnexpectedData,
    /// The server closed the connection before the desktop was shown. n0: the [`Stage`] reached (0-4).
    ClosedBeforeConnected,
    /// More desktop size changes than the engine allows per second.
    TooManyResizes,
}

/// Network failure codes (MyXterm's own, not an OS error number).
pub mod net_error {
    pub const OTHER: u32 = 0;
    pub const RESOLVE: u32 = 1;
    pub const REFUSED: u32 = 2;
    pub const UNREACHABLE: u32 = 3;
    pub const RESET: u32 = 4;
    pub const TIMED_OUT: u32 = 5;
}

/// Which deadline expired (also: which wait got unexpected bytes).
pub mod timeout_at {
    pub const CONNECT: u32 = 0;
    pub const VERSION: u32 = 1;
    pub const NEGOTIATE: u32 = 2;
    pub const GO_WAIT: u32 = 3;
    pub const TLS: u32 = 4;
    pub const PASSWORD_WAIT: u32 = 5;
    pub const AUTH: u32 = 6;
    pub const INIT: u32 = 7;
    pub const WRITE: u32 = 8;
}

/// TLS failure codes.
pub mod tls_error {
    pub const OTHER: u32 = 0;
    pub const HANDSHAKE: u32 = 1;
    pub const PROTOCOL_VERSION: u32 = 2;
    pub const NAME: u32 = 3;
}

/// Engine failure codes.
pub mod engine_error {
    pub const OTHER: u32 = 0;
    pub const BAD_REQUEST: u32 = 1;
    pub const RANDOM: u32 = 2;
    pub const NONCE: u32 = 3;
}

/// Text from the server, escaped (control, bidi and zero-width characters, invalid UTF-8) and capped at
/// [`SERVER_TEXT_CAP`] characters while it is decoded. There is no public constructor: the only way to get one is
/// to decode it, so no server string reaches the UI unescaped.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerText(String);

impl ServerText {
    fn from_bytes(b: &[u8]) -> ServerText {
        ServerText(clean(b))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for ServerText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl std::fmt::Display for ServerText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Escaped and capped.
fn clean(b: &[u8]) -> String {
    let mut out = myxterm_tlstrust::escape(b);
    if out.chars().count() > SERVER_TEXT_CAP {
        out = out.chars().take(SERVER_TEXT_CAP).collect::<String>() + "…";
    }
    out
}

/// Helper → app.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    HelloAck {
        version: u16,
    },
    Stage(Stage),
    /// The version the server speaks, what it offered and what MyXterm's policy chose. The helper waits for `Go`.
    Security {
        minor: u8,
        offered: Offered,
        chosen: u8,
        nonce: u64,
    },
    /// After `Go` for VeNCrypt: the X.509 subtype chosen.
    TlsSubtype {
        subtype: u32,
    },
    /// The certificate is not trusted by the system and nothing is pinned: the session ends; the app may offer to
    /// trust it and start a new attempt ([`crate::sequence::Sequence::retry_trusting`]).
    CertUntrusted(Box<CertInfo>),
    /// The pinned certificate was replaced: a hard stop.
    CertChanged {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    /// TLS is up with this certificate (trusted by the system or pinned).
    TlsVerified {
        sha256: [u8; 32],
    },
    NeedPassword {
        nonce: u64,
        kind: CredentialKind,
    },
    Connected {
        width: u16,
        height: u16,
        tls: bool,
        auth: Auth,
        name: ServerText,
    },
    Resize {
        width: u16,
        height: u16,
    },
    FrameEnd,
    Bell,
    /// Clipboard text from the server with [`ClipboardMode::Off`]: counted, dropped (cumulative, saturating).
    CutTextDropped {
        count: u32,
        bytes: u64,
    },
    /// The first server byte after the full update for this epoch's `Visible` was asked for.
    Refreshed {
        epoch: u32,
    },
    Closed {
        reason: CloseReason,
    },
    Failed {
        phase: FailPhase,
        kind: FailKind,
        numbers: [u32; 10],
        detail: ServerText,
    },
    /// [`Transport::Relay`]: 1..=[`MAX_WIRE`] bytes for the server. Taken by the app's reader for the relay; never
    /// reaches the UI or the `Sequence`.
    Wire(Vec<u8>),
    /// [`Transport::Relay`]: this many server bytes were consumed (reader only, as [`Event::Wire`]).
    WireAck {
        bytes: u32,
    },
    /// Clipboard text from the server (classic ServerCutText or an extended provide), cleaned, with
    /// [`ClipboardMode::Text`] only. Latest wins in the reader, together with [`Event::RemoteClipboard`].
    CutText(RemoteText),
    /// The server's clipboard changed without text this tab takes (see [`RemoteClip`]).
    RemoteClipboard(RemoteClip),
    /// What the server's first extended clipboard caps allow (at most once per connection).
    ClipboardCaps(ServerCaps),
    /// Text announced with a notify was not asked for within 10 s: the helper withdrew it and dropped it.
    ClipOfferLapsed,
}

fn stage_code(s: Stage) -> u8 {
    match s {
        Stage::Connecting => 0,
        Stage::Negotiating => 1,
        Stage::Tls => 2,
        Stage::Authenticating => 3,
        Stage::Initializing => 4,
    }
}

fn stage_from(c: u8) -> Result<Stage, DecodeError> {
    Ok(match c {
        0 => Stage::Connecting,
        1 => Stage::Negotiating,
        2 => Stage::Tls,
        3 => Stage::Authenticating,
        4 => Stage::Initializing,
        _ => return Err(DecodeError("bad stage")),
    })
}

const PHASES: [FailPhase; 8] = [
    FailPhase::Connect,
    FailPhase::Version,
    FailPhase::Negotiate,
    FailPhase::Tls,
    FailPhase::Auth,
    FailPhase::Init,
    FailPhase::Session,
    FailPhase::Engine,
];

const KINDS: [FailKind; 22] = [
    FailKind::Network,
    FailKind::Timeout,
    FailKind::NotRfb,
    FailKind::UnsupportedVersion,
    FailKind::VersionCannotMeetPolicy,
    FailKind::NoAllowedType,
    FailKind::VeNCryptNoX509,
    FailKind::Refused,
    FailKind::AuthFailed,
    FailKind::BytesBeforeTls,
    FailKind::Tls,
    FailKind::DesktopTooLarge,
    FailKind::DesktopEmpty,
    FailKind::Protocol,
    FailKind::RefreshTimeout,
    FailKind::Stalled,
    FailKind::MemoryLimit,
    FailKind::CredentialShape,
    FailKind::Engine,
    FailKind::UnexpectedData,
    FailKind::ClosedBeforeConnected,
    FailKind::TooManyResizes,
];

fn code_of<T: PartialEq>(table: &[T], v: &T) -> u8 {
    table
        .iter()
        .position(|x| x == v)
        .and_then(|i| u8::try_from(i).ok())
        .unwrap_or(u8::MAX)
}

fn from_code<T: Copy>(table: &[T], c: u8, what: &'static str) -> Result<T, DecodeError> {
    table.get(usize::from(c)).copied().ok_or(DecodeError(what))
}

impl FailKind {
    /// Whether the server's own text may come with it.
    pub fn has_detail(self) -> bool {
        matches!(self, FailKind::Refused | FailKind::AuthFailed)
    }
}

/// Server text on the pipe: `u16 len | bytes` (any bytes; escaped when decoded).
fn put_text(w: &mut Writer, b: &[u8]) {
    let n = b.len().min(MAX_STRING);
    w.u16(n as u16).bytes(&b[..n]);
}

fn read_text(r: &mut Reader<'_>) -> Result<ServerText, DecodeError> {
    let n = usize::from(r.u16()?);
    if n > MAX_STRING {
        return Err(DecodeError("text too long"));
    }
    Ok(ServerText::from_bytes(r.take(n)?))
}

/// A certificate as the VNC helper sends it: its text fields as bytes, escaped and capped on decode.
pub mod cert {
    use super::*;

    /// At most this many names are sent.
    pub const MAX_NAMES: usize = 64;

    pub fn put(w: &mut Writer, c: &CertInfo) {
        put_text(w, c.subject.as_bytes());
        put_text(w, c.issuer.as_bytes());
        let n = c.sans.len().min(MAX_NAMES);
        w.u8(n as u8);
        for s in &c.sans[..n] {
            put_text(w, s.as_bytes());
        }
        w.bool(c.not_before.is_some())
            .i64(c.not_before.unwrap_or(0))
            .bool(c.not_after.is_some())
            .i64(c.not_after.unwrap_or(0))
            .bytes(&c.sha256);
        put_text(w, c.error.as_bytes());
    }

    pub fn read(r: &mut Reader<'_>) -> Result<CertInfo, DecodeError> {
        let subject = read_text(r)?.0;
        let issuer = read_text(r)?.0;
        let n = usize::from(r.u8()?);
        if n > MAX_NAMES {
            return Err(DecodeError("too many names"));
        }
        let mut sans = Vec::with_capacity(n);
        for _ in 0..n {
            sans.push(read_text(r)?.0);
        }
        let has_nb = r.bool()?;
        let nb = r.i64()?;
        let has_na = r.bool()?;
        let na = r.i64()?;
        let sha256 = r.fp()?;
        let error = read_text(r)?.0;
        Ok(CertInfo {
            subject,
            issuer,
            sans,
            not_before: has_nb.then_some(nb),
            not_after: has_na.then_some(na),
            sha256,
            error,
        })
    }
}

/// A frame built with its exact size: nothing is reallocated, so no stray copy of what it holds is left behind.
fn exact(tag: u8, payload_len: usize, fill: impl FnOnce(&mut Vec<u8>)) -> Zeroizing<Vec<u8>> {
    let mut v = Zeroizing::new(Vec::with_capacity(5 + payload_len));
    v.extend_from_slice(
        &u32::try_from(1 + payload_len)
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    v.push(tag);
    fill(&mut v);
    debug_assert_eq!(v.len(), 5 + payload_len);
    v
}

fn put_secret(v: &mut Vec<u8>, s: &str) {
    v.extend_from_slice(&(s.len() as u16).to_le_bytes());
    v.extend_from_slice(s.as_bytes());
}

/// A credential read straight from the payload into zeroizing storage.
fn read_secret(r: &mut Reader<'_>) -> Result<Secret, DecodeError> {
    let n = usize::from(r.u16()?);
    if n > MAX_CREDENTIAL {
        return Err(DecodeError("credential too long"));
    }
    let b = r.take(n)?;
    let s = std::str::from_utf8(b).map_err(|_| DecodeError("not UTF-8"))?;
    let mut z = Zeroizing::new(String::with_capacity(n));
    z.push_str(s);
    Ok(Secret(z))
}

impl Command {
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        use tag::*;
        match self {
            Command::Hello => {
                let mut w = Writer::new(HELLO);
                w.u16(VERSION).u32(MAGIC);
                w.finish()
            }
            Command::Connect(r) => {
                let mut w = Writer::new(CONNECT);
                w.u8(match r.transport {
                    Transport::Tcp => 0,
                    Transport::Relay => 1,
                })
                .str(&r.host)
                .u16(r.port)
                .str(&r.tls_name)
                .u32(r.allowed)
                .u16(r.max_width)
                .u16(r.max_height)
                .u32(r.max_pixels)
                .bool(r.pin.is_some())
                .bytes(&r.pin.unwrap_or([0; 32]))
                .u8(r.clipboard.code());
                w.finish()
            }
            Command::Go { nonce } => {
                let mut w = Writer::new(GO);
                w.u64(*nonce);
                w.finish()
            }
            Command::Credentials {
                nonce,
                user,
                password,
            } => {
                let user_len = user.as_ref().map_or(0, |u| 2 + u.0.len());
                exact(CREDENTIALS, 8 + 1 + user_len + 2 + password.0.len(), |v| {
                    v.extend_from_slice(&nonce.to_le_bytes());
                    v.push(u8::from(user.is_some()));
                    if let Some(u) = user {
                        put_secret(v, &u.0);
                    }
                    put_secret(v, &password.0);
                })
            }
            Command::Key { keysym, down } => {
                let mut w = Writer::new(KEY);
                w.u32(*keysym).bool(*down);
                w.finish()
            }
            Command::Pointer { buttons, x, y } => {
                let mut w = Writer::new(POINTER);
                w.u8(*buttons).u16(*x).u16(*y);
                w.finish()
            }
            Command::ReleaseAll => Writer::new(RELEASE_ALL).finish(),
            Command::Visible { shown, epoch } => {
                let mut w = Writer::new(VISIBLE);
                w.bool(*shown).u32(*epoch);
                w.finish()
            }
            Command::Refresh => Writer::new(REFRESH).finish(),
            Command::Disconnect => Writer::new(DISCONNECT).finish(),
            Command::Wire(b) => {
                let mut w = Writer::new(WIRE);
                w.bytes(b);
                w.finish()
            }
            Command::WireAck { bytes } => {
                let mut w = Writer::new(WIRE_ACK);
                w.u32(*bytes);
                w.finish()
            }
            Command::WireEnd => Writer::new(WIRE_END).finish(),
            Command::CutText { wire, text } => exact(CUT_TEXT, 1 + text.as_str().len(), |v| {
                v.push(wire.code());
                v.extend_from_slice(text.as_str().as_bytes());
            }),
            Command::ClipRequest => Writer::new(CLIP_REQUEST).finish(),
        }
    }

    pub fn decode(t: u8, p: &[u8]) -> Result<Command, DecodeError> {
        let mut r = Reader::new(p);
        let c = match t {
            tag::HELLO => {
                let version = r.u16()?;
                if r.u32()? != MAGIC {
                    return Err(DecodeError("not a VNC hello"));
                }
                if version != VERSION {
                    return Err(DecodeError("pipe version"));
                }
                Command::Hello
            }
            tag::CONNECT => {
                let transport = match r.u8()? {
                    0 => Transport::Tcp,
                    1 => Transport::Relay,
                    _ => return Err(DecodeError("transport")),
                };
                let host = r.str()?;
                let port = r.u16()?;
                let tls_name = r.str()?;
                let allowed = r.u32()?;
                let max_width = r.u16()?;
                let max_height = r.u16()?;
                let max_pixels = r.u32()?;
                let has_pin = r.bool()?;
                let pin = r.fp()?;
                let clipboard =
                    ClipboardMode::from_code(r.u8()?).ok_or(DecodeError("clipboard mode"))?;
                let req = Request {
                    transport,
                    host,
                    port,
                    tls_name,
                    allowed,
                    max_width,
                    max_height,
                    max_pixels,
                    pin: has_pin.then_some(pin),
                    clipboard,
                };
                req.check().map_err(DecodeError)?;
                Command::Connect(Box::new(req))
            }
            tag::GO => Command::Go { nonce: r.u64()? },
            tag::CREDENTIALS => {
                let nonce = r.u64()?;
                let user = if r.bool()? {
                    Some(read_secret(&mut r)?)
                } else {
                    None
                };
                let password = read_secret(&mut r)?;
                Command::Credentials {
                    nonce,
                    user,
                    password,
                }
            }
            tag::KEY => Command::Key {
                keysym: r.u32()?,
                down: r.bool()?,
            },
            tag::POINTER => Command::Pointer {
                buttons: r.u8()?,
                x: r.u16()?,
                y: r.u16()?,
            },
            tag::RELEASE_ALL => Command::ReleaseAll,
            tag::VISIBLE => Command::Visible {
                shown: r.bool()?,
                epoch: r.u32()?,
            },
            tag::REFRESH => Command::Refresh,
            tag::DISCONNECT => Command::Disconnect,
            tag::WIRE => Command::Wire(r.take(wire_bytes(p)?.len())?.to_vec()),
            tag::WIRE_ACK => Command::WireAck { bytes: r.u32()? },
            tag::WIRE_END => Command::WireEnd,
            tag::CUT_TEXT => {
                let wire = Wire::from_code(r.u8()?).ok_or(DecodeError("clipboard wire"))?;
                let text = LocalText::decode(r.take(p.len().saturating_sub(1))?)?;
                if wire == Wire::Classic && !text.is_latin1() {
                    return Err(DecodeError("clipboard text not Latin-1"));
                }
                Command::CutText { wire, text }
            }
            tag::CLIP_REQUEST => Command::ClipRequest,
            _ => return Err(DecodeError("unknown command")),
        };
        r.end()?;
        Ok(c)
    }
}

/// A wire frame's payload: 1..=[`MAX_WIRE`] bytes, taken whole (the caller's reader then has nothing left).
pub fn wire_bytes(p: &[u8]) -> Result<&[u8], DecodeError> {
    if p.is_empty() || p.len() > MAX_WIRE as usize {
        return Err(DecodeError("wire frame size"));
    }
    Ok(p)
}

/// The helper's way to write the two events that carry server text: the raw bytes go on the pipe, the app escapes
/// them while decoding.
pub fn connected_frame(width: u16, height: u16, auth: Auth, name: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut w = Writer::new(tag::CONNECTED);
    w.u16(width).u16(height).bool(auth.is_tls()).u8(auth.code());
    put_text(&mut w, name);
    w.finish()
}

/// See [`connected_frame`]. `detail` is dropped for kinds that carry no server text.
pub fn failed_frame(
    phase: FailPhase,
    kind: FailKind,
    numbers: [u32; 10],
    detail: &[u8],
) -> Zeroizing<Vec<u8>> {
    let mut w = Writer::new(tag::FAILED);
    w.u8(code_of(&PHASES, &phase)).u8(code_of(&KINDS, &kind));
    for n in numbers {
        w.u32(n);
    }
    put_text(&mut w, if kind.has_detail() { detail } else { &[] });
    w.finish()
}

impl Event {
    /// Encodes an event. Server text is written in its already escaped form (the helper writes the raw bytes with
    /// [`connected_frame`] and [`failed_frame`]).
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        use tag::*;
        match self {
            Event::HelloAck { version } => {
                let mut w = Writer::new(HELLO_ACK);
                w.u16(*version).u32(MAGIC);
                w.finish()
            }
            Event::Stage(s) => {
                let mut w = Writer::new(STAGE);
                w.u8(stage_code(*s));
                w.finish()
            }
            Event::Security {
                minor,
                offered,
                chosen,
                nonce,
            } => {
                let mut w = Writer::new(SECURITY);
                w.u8(*minor).bytes(&offered.0).u8(*chosen).u64(*nonce);
                w.finish()
            }
            Event::TlsSubtype { subtype } => {
                let mut w = Writer::new(TLS_SUBTYPE);
                w.u32(*subtype);
                w.finish()
            }
            Event::CertUntrusted(c) => {
                let mut w = Writer::new(CERT_UNTRUSTED);
                cert::put(&mut w, c);
                w.finish()
            }
            Event::CertChanged { pinned, presented } => {
                let mut w = Writer::new(CERT_CHANGED);
                w.bytes(pinned);
                cert::put(&mut w, presented);
                w.finish()
            }
            Event::TlsVerified { sha256 } => {
                let mut w = Writer::new(TLS_VERIFIED);
                w.bytes(sha256);
                w.finish()
            }
            Event::NeedPassword { nonce, kind } => {
                let mut w = Writer::new(NEED_PASSWORD);
                w.u64(*nonce).u8(match kind {
                    CredentialKind::Password => 0,
                    CredentialKind::UserPassword => 1,
                });
                w.finish()
            }
            Event::Connected {
                width,
                height,
                tls,
                auth,
                name,
            } => {
                let mut w = Writer::new(CONNECTED);
                w.u16(*width).u16(*height).bool(*tls).u8(auth.code());
                put_text(&mut w, name.0.as_bytes());
                w.finish()
            }
            Event::Resize { width, height } => {
                let mut w = Writer::new(RESIZE);
                w.u16(*width).u16(*height);
                w.finish()
            }
            Event::FrameEnd => Writer::new(FRAME_END).finish(),
            Event::Bell => Writer::new(BELL).finish(),
            Event::CutTextDropped { count, bytes } => {
                let mut w = Writer::new(CUT_TEXT_DROPPED);
                w.u32(*count).u64(*bytes);
                w.finish()
            }
            Event::Refreshed { epoch } => {
                let mut w = Writer::new(REFRESHED);
                w.u32(*epoch);
                w.finish()
            }
            Event::Closed { reason } => {
                let mut w = Writer::new(CLOSED);
                w.u8(match reason {
                    CloseReason::Server => 0,
                });
                w.finish()
            }
            Event::Failed {
                phase,
                kind,
                numbers,
                detail,
            } => failed_frame(*phase, *kind, *numbers, detail.0.as_bytes()),
            Event::Wire(b) => {
                let mut w = Writer::new(WIRE_EVENT);
                w.bytes(b);
                w.finish()
            }
            Event::WireAck { bytes } => {
                let mut w = Writer::new(WIRE_ACK_EVENT);
                w.u32(*bytes);
                w.finish()
            }
            Event::CutText(t) => exact(SERVER_CUT_TEXT, t.as_str().len(), |v| {
                v.extend_from_slice(t.as_str().as_bytes())
            }),
            Event::RemoteClipboard(state) => {
                let mut w = Writer::new(REMOTE_CLIPBOARD);
                w.u8(state.code());
                w.finish()
            }
            Event::ClipboardCaps(c) => {
                let mut w = Writer::new(CLIPBOARD_CAPS);
                w.u8(c.flags).u32(c.direct_max);
                w.finish()
            }
            Event::ClipOfferLapsed => Writer::new(CLIP_OFFER_LAPSED).finish(),
        }
    }

    pub fn decode(t: u8, p: &[u8]) -> Result<Event, DecodeError> {
        let mut r = Reader::new(p);
        let e = match t {
            tag::HELLO_ACK => {
                let version = r.u16()?;
                if r.u32()? != MAGIC {
                    return Err(DecodeError("not a VNC helper"));
                }
                Event::HelloAck { version }
            }
            tag::STAGE => Event::Stage(stage_from(r.u8()?)?),
            tag::SECURITY => {
                let minor = r.u8()?;
                let mut offered = [0u8; 32];
                offered.copy_from_slice(r.take(32)?);
                Event::Security {
                    minor,
                    offered: Offered(offered),
                    chosen: r.u8()?,
                    nonce: r.u64()?,
                }
            }
            tag::TLS_SUBTYPE => Event::TlsSubtype { subtype: r.u32()? },
            tag::CERT_UNTRUSTED => Event::CertUntrusted(Box::new(cert::read(&mut r)?)),
            tag::CERT_CHANGED => {
                let pinned = r.fp()?;
                Event::CertChanged {
                    pinned,
                    presented: Box::new(cert::read(&mut r)?),
                }
            }
            tag::TLS_VERIFIED => Event::TlsVerified { sha256: r.fp()? },
            tag::NEED_PASSWORD => Event::NeedPassword {
                nonce: r.u64()?,
                kind: match r.u8()? {
                    0 => CredentialKind::Password,
                    1 => CredentialKind::UserPassword,
                    _ => return Err(DecodeError("credential kind")),
                },
            },
            tag::CONNECTED => Event::Connected {
                width: r.u16()?,
                height: r.u16()?,
                tls: r.bool()?,
                auth: Auth::from_code(r.u8()?).ok_or(DecodeError("auth"))?,
                name: read_text(&mut r)?,
            },
            tag::RESIZE => Event::Resize {
                width: r.u16()?,
                height: r.u16()?,
            },
            tag::FRAME_END => Event::FrameEnd,
            tag::BELL => Event::Bell,
            tag::CUT_TEXT_DROPPED => Event::CutTextDropped {
                count: r.u32()?,
                bytes: r.u64()?,
            },
            tag::REFRESHED => Event::Refreshed { epoch: r.u32()? },
            tag::CLOSED => Event::Closed {
                reason: match r.u8()? {
                    0 => CloseReason::Server,
                    _ => return Err(DecodeError("close reason")),
                },
            },
            tag::FAILED => {
                let phase = from_code(&PHASES, r.u8()?, "fail phase")?;
                let kind = from_code(&KINDS, r.u8()?, "fail kind")?;
                let mut numbers = [0u32; 10];
                for n in &mut numbers {
                    *n = r.u32()?;
                }
                let detail = read_text(&mut r)?;
                if !detail.is_empty() && !kind.has_detail() {
                    return Err(DecodeError("text on a failure that has none"));
                }
                Event::Failed {
                    phase,
                    kind,
                    numbers,
                    detail,
                }
            }
            tag::WIRE_EVENT => Event::Wire(r.take(wire_bytes(p)?.len())?.to_vec()),
            tag::WIRE_ACK_EVENT => Event::WireAck { bytes: r.u32()? },
            tag::SERVER_CUT_TEXT => Event::CutText(RemoteText::decode(r.take(p.len())?)?),
            tag::REMOTE_CLIPBOARD => Event::RemoteClipboard(
                RemoteClip::from_code(r.u8()?).ok_or(DecodeError("remote clipboard state"))?,
            ),
            tag::CLIPBOARD_CAPS => {
                let flags = r.u8()?;
                let direct_max = r.u32()?;
                if flags & !ServerCaps::ALL != 0 || direct_max > crate::clipboard::MAX_DIRECT {
                    return Err(DecodeError("clipboard caps"));
                }
                Event::ClipboardCaps(ServerCaps { flags, direct_max })
            }
            tag::CLIP_OFFER_LAPSED => Event::ClipOfferLapsed,
            _ => return Err(DecodeError("unknown event")),
        };
        r.end()?;
        Ok(e)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn split(f: &[u8]) -> (u8, &[u8]) {
        let len = u32::from_le_bytes(f[..4].try_into().unwrap()) as usize;
        assert_eq!(len + 4, f.len(), "length field");
        (f[4], &f[5..])
    }

    fn secret(s: &str) -> Secret {
        Secret::new(Zeroizing::new(s.to_string())).unwrap()
    }

    pub(crate) fn request() -> Request {
        Request {
            transport: Transport::Tcp,
            host: "lab-vm".into(),
            port: 5900,
            tls_name: "lab-vm".into(),
            allowed: allowed::ALL,
            max_width: MAX_SIDE,
            max_height: MAX_SIDE,
            max_pixels: DEFAULT_MAX_PIXELS,
            pin: None,
            clipboard: ClipboardMode::Text,
        }
    }

    fn commands() -> Vec<Command> {
        vec![
            Command::Hello,
            Command::Connect(Box::new(request())),
            Command::Connect(Box::new(Request {
                allowed: allowed::X509_VNC,
                pin: Some([7; 32]),
                ..request()
            })),
            Command::Connect(Box::new(Request {
                clipboard: ClipboardMode::Off,
                ..request()
            })),
            Command::Go { nonce: u64::MAX },
            Command::Credentials {
                nonce: 3,
                user: None,
                password: secret("pw"),
            },
            Command::Credentials {
                nonce: 4,
                user: Some(secret("Иван")),
                password: secret(&"p".repeat(MAX_CREDENTIAL)),
            },
            Command::Key {
                keysym: 0xff0d,
                down: true,
            },
            Command::Pointer {
                buttons: 0b101,
                x: 300,
                y: 7,
            },
            Command::ReleaseAll,
            Command::Visible {
                shown: true,
                epoch: 9,
            },
            Command::Refresh,
            Command::Disconnect,
            Command::ClipRequest,
        ]
    }

    fn cert_info() -> CertInfo {
        CertInfo {
            subject: "CN=lab-vm".into(),
            issuer: "CN=lab CA".into(),
            sans: vec!["lab-vm".into(), "10.0.0.1".into()],
            not_before: Some(1),
            not_after: None,
            sha256: [9; 32],
            error: "unknown issuer".into(),
        }
    }

    fn events() -> Vec<Event> {
        vec![
            Event::HelloAck { version: VERSION },
            Event::Stage(Stage::Tls),
            Event::Security {
                minor: 8,
                offered: Offered::from_types(&[2, 19, 30]),
                chosen: 19,
                nonce: 5,
            },
            Event::TlsSubtype {
                subtype: security::X509_VNC,
            },
            Event::CertUntrusted(Box::new(cert_info())),
            Event::CertChanged {
                pinned: [1; 32],
                presented: Box::new(cert_info()),
            },
            Event::TlsVerified { sha256: [2; 32] },
            Event::NeedPassword {
                nonce: 6,
                kind: CredentialKind::UserPassword,
            },
            Event::Connected {
                width: 1920,
                height: 1080,
                tls: true,
                auth: Auth::X509Plain,
                name: ServerText::from_bytes(b"desk"),
            },
            Event::Resize {
                width: 800,
                height: 600,
            },
            Event::FrameEnd,
            Event::Bell,
            Event::CutTextDropped {
                count: 3,
                bytes: 1 << 40,
            },
            Event::Refreshed { epoch: 2 },
            Event::Closed {
                reason: CloseReason::Server,
            },
            Event::Failed {
                phase: FailPhase::Auth,
                kind: FailKind::AuthFailed,
                numbers: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0],
                detail: ServerText::from_bytes(b"wrong password"),
            },
            Event::RemoteClipboard(RemoteClip::Available),
            Event::ClipboardCaps(ServerCaps {
                flags: ServerCaps::NOTIFY | ServerCaps::REQUEST,
                direct_max: 0,
            }),
            Event::ClipOfferLapsed,
        ]
    }

    #[test]
    fn every_message_round_trips_and_refuses_truncation_and_trailing_bytes() {
        for c in commands() {
            let f = c.encode();
            let (t, p) = split(&f);
            assert_eq!(Command::decode(t, p).unwrap(), c);
            for cut in 0..p.len() {
                assert!(Command::decode(t, &p[..cut]).is_err(), "{c:?} cut at {cut}");
            }
            let mut long = p.to_vec();
            long.push(0);
            assert!(Command::decode(t, &long).is_err(), "{c:?} trailing");
        }
        for e in events() {
            let f = e.encode();
            let (t, p) = split(&f);
            assert_eq!(Event::decode(t, p).unwrap(), e);
            for cut in 0..p.len() {
                assert!(Event::decode(t, &p[..cut]).is_err(), "{e:?} cut at {cut}");
            }
            let mut long = p.to_vec();
            long.push(0);
            assert!(Event::decode(t, &long).is_err(), "{e:?} trailing");
        }
    }

    #[test]
    fn wire_messages_round_trip_with_their_fixed_tags_and_sizes() {
        let max = vec![0xAB; MAX_WIRE as usize];
        for c in [
            Command::Wire(vec![1, 2, 3]),
            Command::Wire(max.clone()),
            Command::WireAck { bytes: 7 },
            Command::WireEnd,
        ] {
            let f = c.encode();
            let (t, p) = split(&f);
            assert_eq!(Command::decode(t, p).unwrap(), c);
        }
        for e in [
            Event::Wire(vec![9]),
            Event::Wire(max.clone()),
            Event::WireAck { bytes: 1 << 20 },
        ] {
            let f = e.encode();
            let (t, p) = split(&f);
            assert_eq!(Event::decode(t, p).unwrap(), e);
        }
        assert_eq!(&Command::Wire(vec![5]).encode()[..], &[2, 0, 0, 0, 0x40, 5]);
        assert_eq!(
            &Command::WireAck { bytes: 1 }.encode()[..],
            &[5, 0, 0, 0, 0x41, 1, 0, 0, 0]
        );
        assert_eq!(&Command::WireEnd.encode()[..], &[1, 0, 0, 0, 0x42]);
        assert_eq!(&Event::Wire(vec![5]).encode()[..], &[2, 0, 0, 0, 0xA0, 5]);
        assert_eq!(
            &Event::WireAck { bytes: 1 }.encode()[..],
            &[5, 0, 0, 0, 0xA1, 1, 0, 0, 0]
        );
        // Empty and oversized wire frames, short and long acks, an end with a payload.
        let mut over = max.clone();
        over.push(0);
        assert!(Command::decode(tag::WIRE, &[]).is_err());
        assert!(Command::decode(tag::WIRE, &over).is_err());
        assert!(Event::decode(tag::WIRE_EVENT, &[]).is_err());
        assert!(Event::decode(tag::WIRE_EVENT, &over).is_err());
        assert!(Command::decode(tag::WIRE_ACK, &[1, 0, 0]).is_err());
        assert!(Event::decode(tag::WIRE_ACK_EVENT, &[1, 0, 0, 0, 0]).is_err());
        assert!(Command::decode(tag::WIRE_END, &[0]).is_err());
        assert_eq!(WIRE.max, MAX_WIRE);
    }

    fn local(t: &str) -> LocalText {
        match crate::clipboard::local_text(t) {
            crate::clipboard::Outgoing::Send { text, .. } => text,
            o => panic!("{o:?}"),
        }
    }

    fn classic(t: &str) -> Command {
        Command::CutText {
            wire: Wire::Classic,
            text: local(t),
        }
    }

    fn extended(t: &str) -> Command {
        Command::CutText {
            wire: Wire::Extended,
            text: local(t),
        }
    }

    /// The clipboard command and event round-trip with their fixed tags, built with their exact size; the app's
    /// decoder refuses an oversized, non-UTF-8 or unclean payload from the helper, and the helper's decoder the same
    /// from the app.
    #[test]
    fn clipboard_text_round_trips_and_each_side_refuses_what_the_other_cannot_send() {
        for c in [
            classic("caf\u{e9}\r\nline"),
            classic(&"x".repeat(crate::clipboard::MAX_SEND)),
            extended("Привет, 世界 \u{1F600}\r\n"),
            extended(&"я".repeat(crate::clipboard::MAX_SEND / 2)),
        ] {
            let f = c.encode();
            assert_eq!(f.capacity(), f.len(), "exact size");
            let (t, p) = split(&f);
            assert_eq!(t, tag::CUT_TEXT);
            assert_eq!(Command::decode(t, p).unwrap(), c);
        }
        assert_eq!(
            &classic("a\u{e9}").encode()[..],
            &[5, 0, 0, 0, 0x13, 0, b'a', 0xc3, 0xa9],
            "the wire, then the text as UTF-8"
        );
        assert_eq!(
            &extended("я").encode()[..],
            &[4, 0, 0, 0, 0x13, 1, 0xd1, 0x8f]
        );
        let remote = RemoteText::from_utf8_wire("Привет\r\nline\0".as_bytes()).unwrap();
        let e = Event::CutText(remote.clone());
        let f = e.encode();
        assert_eq!(f.capacity(), f.len(), "exact size");
        assert_eq!(
            &f[4..],
            &[&[0x92u8][..], "Привет\nline".as_bytes()].concat()[..]
        );
        let (t, p) = split(&f);
        assert_eq!(Event::decode(t, p).unwrap(), e);
        let big = RemoteText::from_latin1(&vec![0xff; crate::clipboard::MAX_RECEIVE]).unwrap();
        let f = Event::CutText(big.clone()).encode();
        let (t, p) = split(&f);
        assert_eq!(Event::decode(t, p).unwrap(), Event::CutText(big));
        // The app refuses from the helper: empty, oversized, not UTF-8, a character the filter removes.
        let over = vec![b'a'; crate::clipboard::MAX_RECEIVE_UTF8 + 1];
        for bad in [
            &b""[..],
            &over,
            b"\xc3",
            b"\xff",
            b"a\x00b",
            b"a\rb",
            "\u{1b}[2J".as_bytes(),
            "\u{85}".as_bytes(),
        ] {
            assert!(
                Event::decode(tag::SERVER_CUT_TEXT, bad).is_err(),
                "{:?}",
                &bad[..bad.len().min(8)]
            );
        }
        // The helper refuses from the app: no wire, an unknown wire, empty, over the send cap, a NUL, a CR, a control
        // character, and on the classic wire a character above U+00FF.
        let mut over = vec![0u8];
        over.extend(vec![b'a'; crate::clipboard::MAX_SEND + 1]);
        for bad in [
            &b""[..],
            &[2, b'a'],
            &[0],
            &[1],
            &over,
            b"\x00a\x00",
            b"\x01a\r\n",
            b"\x01\x1b",
            &[0, 0xc4, 0x80],
            &[0, 0xd1, 0x8f],
        ] {
            assert!(Command::decode(tag::CUT_TEXT, bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            Command::decode(tag::CUT_TEXT, &[1, 0xc4, 0x80]).unwrap(),
            extended("\u{100}"),
            "U+0100 goes on the extended wire"
        );
        // Never printed.
        let shown = format!("{:?} {:?}", classic("hunter2"), e);
        assert!(
            !shown.contains("hunter2") && !shown.contains("line"),
            "{shown}"
        );
        // An unknown clipboard mode in the request is refused.
        let f = Command::Connect(Box::new(request())).encode();
        let (t, p) = split(&f);
        let mut p = p.to_vec();
        *p.last_mut().unwrap() = 2;
        assert!(Command::decode(t, &p).is_err());
    }

    /// Blocking test 15: the request, the server's clipboard news, its caps and the lapsed offer round-trip with
    /// their tags and sizes; unknown states, flags and sizes over the clamp are refused.
    #[test]
    fn extended_clipboard_messages_round_trip_and_refuse_what_cannot_be() {
        assert_eq!(&Command::ClipRequest.encode()[..], &[1, 0, 0, 0, 0x14]);
        assert_eq!(Command::decode(0x14, &[]).unwrap(), Command::ClipRequest);
        assert!(Command::decode(0x14, &[0]).is_err(), "no payload");
        for (e, bytes) in [
            (
                Event::RemoteClipboard(RemoteClip::NoText),
                vec![2, 0, 0, 0, 0x93, 0],
            ),
            (
                Event::RemoteClipboard(RemoteClip::Available),
                vec![2, 0, 0, 0, 0x93, 1],
            ),
            (
                Event::RemoteClipboard(RemoteClip::TooLarge),
                vec![2, 0, 0, 0, 0x93, 2],
            ),
            (
                Event::ClipboardCaps(ServerCaps {
                    flags: ServerCaps::ALL,
                    direct_max: 65535,
                }),
                vec![6, 0, 0, 0, 0x94, 7, 0xff, 0xff, 0, 0],
            ),
            (
                Event::ClipboardCaps(ServerCaps {
                    flags: 0,
                    direct_max: 0,
                }),
                vec![6, 0, 0, 0, 0x94, 0, 0, 0, 0, 0],
            ),
            (Event::ClipOfferLapsed, vec![1, 0, 0, 0, 0x95]),
        ] {
            assert_eq!(&e.encode()[..], &bytes[..], "{e:?}");
            let (t, p) = split(&bytes);
            assert_eq!(Event::decode(t, p).unwrap(), e);
        }
        assert!(Event::decode(0x93, &[3]).is_err(), "unknown state");
        assert!(Event::decode(0x93, &[]).is_err());
        assert!(
            Event::decode(0x94, &[8, 0, 0, 0, 0]).is_err(),
            "unknown flag"
        );
        assert!(
            Event::decode(0x94, &[1, 0, 0, 1, 0]).is_err(),
            "a size over the clamp"
        );
        assert!(Event::decode(0x95, &[0]).is_err());
    }

    #[test]
    fn byte_fixtures() {
        // Hello: version 4 and "VNC1". RDP's hello is `version u16` alone: neither side decodes the other's.
        assert_eq!(
            &Command::Hello.encode()[..],
            &[7, 0, 0, 0, 0x01, 4, 0, 0x31, 0x43, 0x4E, 0x56]
        );
        assert!(Command::decode(0x01, &[9, 0]).is_err(), "an RDP hello");
        assert!(Event::decode(0x81, &[9, 0]).is_err(), "an RDP hello ack");
        assert!(
            Command::decode(0x01, &[1, 0, 0x31, 0x43, 0x4E, 0x56]).is_err(),
            "another pipe version (1: no relay)"
        );
        assert!(
            Command::decode(0x01, &[2, 0, 0x31, 0x43, 0x4E, 0x56]).is_err(),
            "another pipe version (2: no clipboard)"
        );
        assert!(
            Command::decode(0x01, &[3, 0, 0x31, 0x43, 0x4E, 0x56]).is_err(),
            "another pipe version (3: Latin-1 clipboard only)"
        );
        assert_eq!(
            &Command::Go { nonce: 1 }.encode()[..],
            &[9, 0, 0, 0, 0x03, 1, 0, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(
            &Command::Key {
                keysym: 0xff0d,
                down: true
            }
            .encode()[..],
            &[6, 0, 0, 0, 0x10, 0x0d, 0xff, 0, 0, 1]
        );
        assert_eq!(&Event::Bell.encode()[..], &[1, 0, 0, 0, 0x8D]);
        // Strict booleans.
        assert!(Command::decode(tag::KEY, &[0x0d, 0xff, 0, 0, 2]).is_err());
        assert!(Command::decode(tag::VISIBLE, &[2, 0, 0, 0, 0]).is_err());
        // Unknown tags.
        assert!(Command::decode(0x7f, &[]).is_err());
        assert!(
            Event::decode(tag::RECT, &[]).is_err(),
            "rects are the reader's, never an event"
        );
    }

    #[test]
    fn credentials_are_capped_never_cut_and_never_printed() {
        assert!(Secret::new(Zeroizing::new("x".repeat(MAX_CREDENTIAL + 1))).is_none());
        let c = Command::Credentials {
            nonce: 1,
            user: Some(secret("admin")),
            password: secret("hunter2"),
        };
        let shown = format!("{c:?}");
        assert!(
            !shown.contains("hunter2") && !shown.contains("admin"),
            "{shown}"
        );
        // Exact capacity: the frame was never reallocated.
        let f = c.encode();
        assert_eq!(f.capacity(), f.len());
        // Over the cap on the pipe: refused.
        let mut p = 1u64.to_le_bytes().to_vec();
        p.push(0);
        p.extend_from_slice(&((MAX_CREDENTIAL + 1) as u16).to_le_bytes());
        p.extend(std::iter::repeat_n(b'x', MAX_CREDENTIAL + 1));
        assert!(Command::decode(tag::CREDENTIALS, &p).is_err());
    }

    #[test]
    fn requests_are_checked_on_both_sides() {
        assert_eq!(request().check(), Ok(()));
        let bad = [
            Request {
                allowed: 0,
                ..request()
            },
            Request {
                allowed: 1 << 5,
                ..request()
            },
            Request {
                pin: Some([1; 32]),
                ..request()
            },
            Request {
                max_width: MAX_SIDE + 1,
                ..request()
            },
            Request {
                max_height: 0,
                ..request()
            },
            Request {
                max_pixels: MAX_PIXELS + 1,
                ..request()
            },
            Request {
                host: String::new(),
                ..request()
            },
            Request {
                port: 0,
                ..request()
            },
        ];
        for r in bad {
            assert!(r.check().is_err(), "{r:?}");
            let f = Command::Connect(Box::new(r.clone())).encode();
            let (t, p) = split(&f);
            assert!(Command::decode(t, p).is_err(), "the helper refuses {r:?}");
        }
        // A relayed request carries no address; a direct one needs one.
        let relay = Request {
            transport: Transport::Relay,
            host: String::new(),
            port: 0,
            ..request()
        };
        assert_eq!(relay.check(), Ok(()));
        let f = Command::Connect(Box::new(relay.clone())).encode();
        let (t, p) = split(&f);
        assert_eq!(
            Command::decode(t, p).unwrap(),
            Command::Connect(Box::new(relay.clone()))
        );
        for r in [
            Request {
                host: "192.0.2.1".into(),
                ..relay.clone()
            },
            Request {
                port: 5900,
                ..relay.clone()
            },
            Request {
                tls_name: String::new(),
                ..relay.clone()
            },
        ] {
            assert!(r.check().is_err(), "{r:?}");
            let f = Command::Connect(Box::new(r.clone())).encode();
            let (t, p) = split(&f);
            assert!(Command::decode(t, p).is_err(), "the helper refuses {r:?}");
        }
        // Sides up to 8192 with the default pixel budget: two 2560x1440 monitors fit, 8192 x 8192 does not.
        let r = request();
        assert!(r.fits(5120, 1440));
        assert!(!r.fits(5120, 2160));
        assert!(!r.fits(8192, 8192));
        assert!(!r.fits(0, 10));
    }

    #[test]
    fn server_text_is_escaped_and_capped_on_decode() {
        // Latin-1, control and bidi characters: no error, escaped.
        let f = connected_frame(10, 10, Auth::None, b"caf\xe9\x1b[2J\xe2\x80\xaeevil");
        let (t, p) = split(&f);
        let Event::Connected { name, .. } = Event::decode(t, p).unwrap() else {
            panic!()
        };
        assert_eq!(name.as_str(), "caf\\xE9\\u{1b}[2J\\u{202e}evil");
        let f = connected_frame(10, 10, Auth::None, &[b'a'; 4000]);
        let (t, p) = split(&f);
        let Event::Connected { name, .. } = Event::decode(t, p).unwrap() else {
            panic!()
        };
        assert_eq!(name.as_str().chars().count(), SERVER_TEXT_CAP + 1);
        assert!(name.as_str().ends_with('…'));
        // Certificate text too.
        let mut c = cert_info();
        c.subject = "CN=\u{202e}moc.knab".into();
        let f = Event::CertUntrusted(Box::new(c)).encode();
        let (t, p) = split(&f);
        let Event::CertUntrusted(c) = Event::decode(t, p).unwrap() else {
            panic!()
        };
        assert_eq!(c.subject, "CN=\\u{202e}moc.knab");
    }

    #[test]
    fn failure_text_only_where_the_server_gives_one() {
        let f = failed_frame(FailPhase::Session, FailKind::Stalled, [0; 10], b"ignored");
        let (t, p) = split(&f);
        let Event::Failed { detail, .. } = Event::decode(t, p).unwrap() else {
            panic!()
        };
        assert!(detail.is_empty());
        // A helper that sends text anyway is refused.
        let mut w = Writer::new(tag::FAILED);
        w.u8(code_of(&PHASES, &FailPhase::Session))
            .u8(code_of(&KINDS, &FailKind::Stalled));
        for _ in 0..10 {
            w.u32(0);
        }
        put_text(&mut w, b"server says");
        let f = w.finish();
        let (t, p) = split(&f);
        assert!(Event::decode(t, p).is_err());
        // Every kind and phase has a code that round-trips.
        for k in KINDS {
            assert_eq!(from_code(&KINDS, code_of(&KINDS, &k), "").unwrap(), k);
        }
        for ph in PHASES {
            assert_eq!(from_code(&PHASES, code_of(&PHASES, &ph), "").unwrap(), ph);
        }
    }

    #[test]
    fn allowed_bits_match_auth_codes() {
        for c in 0..=255u8 {
            match Auth::from_code(c) {
                Some(a) => {
                    assert_eq!(a.code(), c);
                    assert_ne!(a.bit() & allowed::ALL, 0);
                }
                None => assert!(c > 4),
            }
        }
        assert_eq!(allowed::ALL, 0b11111);
        assert_eq!(
            allowed::TLS,
            Auth::X509None.bit() | Auth::X509Vnc.bit() | Auth::X509Plain.bit()
        );
        let o = Offered::from_types(&[0, 1, 2, 30, 255]);
        assert!(o.contains(30) && o.contains(255) && !o.contains(19));
        assert_eq!(o.count(), 5);
    }
}
