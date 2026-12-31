//! The pipe protocol between the app and one `myxterm-rdp-engine` helper (RDP_EMBED_R1 Q2).
//!
//! Fixed-layout binary, little-endian, length-prefixed, versioned, every length capped:
//! `u32 len | u8 type | payload[len - 1]`, `len <= MAX_MESSAGE`. Strings are `u16 len | UTF-8`, capped at
//! [`MAX_STRING`]. Nothing is JSON, nothing is a shell string.
//!
//! The app treats the helper as untrusted (it relays server data): [`Event::decode`] rejects anything malformed,
//! and every rect and size is checked again against the framebuffer before use ([`crate::Framebuffer`]).
//! The password is never in [`Command::Connect`] (never argv or environment either): the helper asks for it with
//! [`Event::NeedPassword`] only after the TLS handshake verified the server's certificate (OS trust or pin), on the
//! NLA and the TLS-only path alike, and the app answers once with [`Command::Password`] (possibly empty: sign in on
//! the server's own screen). So nothing reads a password, typed or from the keychain, before the certificate
//! decision. The encoded message is a zeroizing buffer.

use myxterm_tlstrust::CertInfo;
use std::io::{self, Read, Write};
use zeroize::Zeroizing;

/// Bumped on any layout change; the helper refuses a different version.
pub const VERSION: u16 = 19;
// Framing and the desktop limits are shared with every remote-desktop protocol (crates/remote-display).
pub use myxterm_remote_display::framebuffer::{MAX_HEIGHT, MAX_PIXELS, MAX_WIDTH};
pub use myxterm_remote_display::pipe::{
    DecodeError, MAX_MESSAGE, MAX_STRING, Reader, Writer, read_header, strip_rows,
};
/// Clipboard text in either direction, in UTF-8 bytes (RDP_CLIPBOARD.md §4). Larger text is not transferred.
pub const MAX_CLIPBOARD_TEXT: usize = 1 << 20;
/// Longest password the app sends (bytes). Longer ones are refused with a message, never cut.
pub const MAX_PASSWORD: usize = MAX_STRING;
/// A gateway's message (MS-TSGU: at most 63,994 bytes of UTF-16) in UTF-8 bytes. Longer: refused, never cut.
pub const MAX_CONSENT: usize = 96 << 10;
/// Smallest desktop (MS-RDPEDISP allows 200 px; the connection sequence takes less, but a pane smaller than this is
/// shown scaled).
pub const MIN_SIZE: u16 = 200;

/// The wire messages of a session whose bytes the app carries ([`ConnectRequest::relayed`]). Their events never become an
/// [`Event`]: the app's reader hands them to the relay.
pub const WIRE: myxterm_remote_display::relay::WireSpec = myxterm_remote_display::relay::WireSpec {
    data_cmd: tag::WIRE,
    ack_cmd: tag::WIRE_ACK,
    end_cmd: tag::WIRE_END,
    data_event: tag::WIRE_EVENT,
    ack_event: tag::WIRE_ACK_EVENT,
    max: 16 << 10,
    window_in: 1 << 20,
    window_out: 64 << 10,
};

/// The largest height asked for at connect ([`MAX_PIXELS`] at the largest width).
const MAX_ASKED_HEIGHT: u16 = 4320;

/// A desktop size as it may be asked for: even width (display control, MS-RDPEDISP 2.2.2.2.1), within the limits. The
/// app asks for exactly this size, so what it gets back is what its pane was measured for (#354).
pub fn valid_size(w: u16, h: u16) -> (u16, u16) {
    (
        w.clamp(MIN_SIZE, MAX_WIDTH) & !1,
        h.clamp(MIN_SIZE, MAX_HEIGHT.min(MAX_ASKED_HEIGHT)),
    )
}

pub use crate::negotiation::NlaPolicy;
/// The remote pointer's shape, reduced by the helper to a cursor the app can show ([`Event::Pointer`]).
pub use myxterm_remote_display::pointer::{PointerShape, classify as classify_pointer};

/// Connection stages for the Connecting card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Connecting,
    Tls,
    Authenticating,
    Negotiating,
    /// The server handed the session over (Server Redirection + RDSTLS, e.g. GNOME's remote login): the helper
    /// reconnects to the same address. Only while connected.
    Redirecting,
    /// Connected to the Remote Desktop Gateway, its TLS and sign-in are next. Only with a [`GatewayRequest`].
    Gateway,
}

/// Typed failures the UI turns into cards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailKind {
    /// TCP connect / DNS / timeout.
    Network,
    /// The server does not offer NLA and the session requires it (P-4).
    NlaNotOffered,
    /// The server only offers Standard RDP Security (P-4).
    StandardSecurityOnly,
    /// The server refused the credentials (CredSSP / logon failure).
    Authentication,
    /// TLS handshake failed for a reason other than the certificate.
    Tls,
    /// The server sent something MyXterm can't process, or exceeded a limit.
    Protocol,
    /// The helper itself failed (version mismatch, bad request).
    Engine,
    /// The server ended the connection during setup, after sign-in, when it was told the client has no graphics
    /// pipeline (MS-RDPEGFX): GNOME Remote Desktop closes with a Disconnect Provider Ultimatum then. Only with
    /// legacy graphics chosen for the session (GFX is advertised otherwise); inferred from where the ultimatum
    /// arrives, so the card keeps the raw error as details.
    GraphicsPipelineRequired,
    /// The server selected a security protocol that wasn't requested or isn't usable (several at once, RDSTLS,
    /// RDSAAD, an unknown bit). Ends before TLS.
    UnsupportedSecurity,
    /// The graphics pipeline broke a rule: capabilities never offered were confirmed, H.264 arrived although it was
    /// disabled, the output was reset too often or to a size beyond the limits.
    GraphicsPipeline,
    /// The helper reached its memory ceiling (a hostile or broken server, or a desktop too large for it).
    MemoryLimit,
    /// A server redirection MyXterm doesn't follow: to another computer, of a kind it doesn't support, too many,
    /// or after a sign-in without NLA.
    RedirectRefused,
    /// The gateway needs something MyXterm hasn't got: a Kerberos, smart card, Entra ID or MFA sign-in, a health check, or
    /// another transport than WebSocket. No password was sent.
    GatewayUnsupported,
    /// The gateway signed the user in and refuses the connection by its policies.
    GatewayDenied,
    /// The gateway can't reach the computer.
    GatewayTarget,
    /// Nothing was typed for the time the gateway allows.
    GatewayIdle,
    /// The gateway ended the connection, for a reason of its own.
    GatewayEnded,
}

/// Where in the connection a failure happened (the card's first words).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailPhase {
    /// TCP connect (or a timeout before the server answered).
    Connect,
    /// X.224 security negotiation (cleartext, before TLS).
    X224,
    Tls,
    /// NLA (CredSSP) sign-in.
    CredSsp,
    /// MCS, licensing and the capability exchange (after TLS / CredSSP, before the desktop).
    Capabilities,
    /// The graphics pipeline, connected.
    Gfx,
    /// The connected session, anything but graphics.
    Session,
    /// The helper itself (version, request, memory).
    Engine,
    /// Following a server redirection (reconnect with RDSTLS).
    Redirection,
    /// Everything between the TCP connection to the gateway and the open channel to the computer.
    Gateway,
}

impl FailPhase {
    fn code(self) -> u8 {
        match self {
            FailPhase::Connect => 0,
            FailPhase::X224 => 1,
            FailPhase::Tls => 2,
            FailPhase::CredSsp => 3,
            FailPhase::Capabilities => 4,
            FailPhase::Gfx => 5,
            FailPhase::Session => 6,
            FailPhase::Engine => 7,
            FailPhase::Redirection => 8,
            FailPhase::Gateway => 9,
        }
    }

    fn from_code(c: u8) -> Option<FailPhase> {
        Some(match c {
            0 => FailPhase::Connect,
            1 => FailPhase::X224,
            2 => FailPhase::Tls,
            3 => FailPhase::CredSsp,
            4 => FailPhase::Capabilities,
            5 => FailPhase::Gfx,
            6 => FailPhase::Session,
            7 => FailPhase::Engine,
            8 => FailPhase::Redirection,
            9 => FailPhase::Gateway,
            _ => return None,
        })
    }

    /// The name a card starts with.
    pub fn label(self) -> &'static str {
        match self {
            FailPhase::Connect => "Connection",
            FailPhase::X224 => "Security negotiation (X.224)",
            FailPhase::Tls => "TLS",
            FailPhase::CredSsp => "NLA sign-in (CredSSP)",
            FailPhase::Capabilities => "Session setup (capabilities)",
            FailPhase::Gfx => "Graphics pipeline (GFX)",
            FailPhase::Session => "Session",
            FailPhase::Engine => "RDP engine",
            FailPhase::Redirection => "Server redirection (RDSTLS)",
            FailPhase::Gateway => "Remote Desktop Gateway",
        }
    }
}

impl FailKind {
    fn code(self) -> u8 {
        match self {
            FailKind::Network => 0,
            FailKind::NlaNotOffered => 1,
            FailKind::StandardSecurityOnly => 2,
            FailKind::Authentication => 3,
            FailKind::Tls => 4,
            FailKind::Protocol => 5,
            FailKind::Engine => 6,
            FailKind::GraphicsPipelineRequired => 7,
            FailKind::UnsupportedSecurity => 8,
            FailKind::GraphicsPipeline => 9,
            FailKind::MemoryLimit => 10,
            FailKind::RedirectRefused => 11,
            FailKind::GatewayUnsupported => 12,
            FailKind::GatewayDenied => 13,
            FailKind::GatewayTarget => 14,
            FailKind::GatewayIdle => 15,
            FailKind::GatewayEnded => 16,
        }
    }

    fn from_code(c: u8) -> Option<FailKind> {
        Some(match c {
            0 => FailKind::Network,
            1 => FailKind::NlaNotOffered,
            2 => FailKind::StandardSecurityOnly,
            3 => FailKind::Authentication,
            4 => FailKind::Tls,
            5 => FailKind::Protocol,
            6 => FailKind::Engine,
            7 => FailKind::GraphicsPipelineRequired,
            8 => FailKind::UnsupportedSecurity,
            9 => FailKind::GraphicsPipeline,
            10 => FailKind::MemoryLimit,
            11 => FailKind::RedirectRefused,
            12 => FailKind::GatewayUnsupported,
            13 => FailKind::GatewayDenied,
            14 => FailKind::GatewayTarget,
            15 => FailKind::GatewayIdle,
            16 => FailKind::GatewayEnded,
            _ => return None,
        })
    }
}

/// What the helper does with the app's answer: `Some(autologon)` for the Client Info PDU, `None`: refuse it.
///
/// TLS only: with an empty password the server shows its own sign-in screen. NLA: the password signs in, so an empty
/// one is refused unless the user said the account has none (`blank`, issue #471).
pub fn autologon(nla: bool, empty: bool, blank: bool) -> Option<bool> {
    match (nla, empty) {
        (true, true) if !blank => None,
        (true, _) => Some(true),
        (false, empty) => Some(!empty),
    }
}

/// What the app asks the helper to connect to. Holds no password (see [`Command::Password`]).
/// One piece of a file transfer, either way (RDP_CLIPBOARD_R1 Q3: small pieces, one at a time).
pub const MAX_CHUNK: usize = 1 << 20;
/// Files the app may offer to the remote at once (RDP_CLIPBOARD_R1 B2).
pub const MAX_OFFER_FILES: usize = 1000;
/// Entries of a remote file list passed to the app (RDP_CLIPBOARD_R1 B12: keeps the message under [`MAX_MESSAGE`]).
pub const MAX_REMOTE_FILES: usize = 4000;
/// A file name crossing the pipe, in UTF-8 bytes (base names only).
pub const MAX_FILE_NAME: usize = 255;

/// A local file offered to the remote: base name, size, modification time (Unix seconds).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    pub name: String,
    pub size: u64,
    pub mtime: u64,
}

/// One entry of a remote file list, with its index in the remote's list (the index the remote expects back).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteFile {
    pub index: u32,
    pub name: String,
    pub size: Option<u64>,
    pub dir: bool,
    /// Inside a copied folder (has a relative path): not saved in this version.
    pub nested: bool,
}

/// Whether clipboard text may cross the pipe: all of it or nothing (RDP_CLIPBOARD_R1 B6).
pub fn clipboard_text_fits(s: &str) -> bool {
    s.len() <= MAX_CLIPBOARD_TEXT
}

/// What the session's clipboard channel may carry (RDP_CLIPBOARD.md §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipboardMode {
    Off,
    Text,
    TextAndFiles,
}

impl ClipboardMode {
    fn code(self) -> u8 {
        match self {
            ClipboardMode::Off => 0,
            ClipboardMode::Text => 1,
            ClipboardMode::TextAndFiles => 2,
        }
    }
    fn from_code(c: u8) -> Option<ClipboardMode> {
        Some(match c {
            0 => ClipboardMode::Off,
            1 => ClipboardMode::Text,
            2 => ClipboardMode::TextAndFiles,
            _ => return None,
        })
    }
}

/// Whether the session plays the remote computer's sound (PROTO-107).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoundMode {
    /// No sound channel is registered at all.
    #[default]
    Off,
    On,
    /// As [`SoundMode::On`], muted from the start: a reconnect keeps the tab's mute without a moment of sound.
    Muted,
}

impl SoundMode {
    fn code(self) -> u8 {
        match self {
            SoundMode::Off => 0,
            SoundMode::On => 1,
            SoundMode::Muted => 2,
        }
    }
    fn from_code(c: u8) -> Option<SoundMode> {
        Some(match c {
            0 => SoundMode::Off,
            1 => SoundMode::On,
            2 => SoundMode::Muted,
            _ => return None,
        })
    }
}

/// How the session's shared folders are ([`Event::Folders`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FolderState {
    /// The server hasn't taken them (yet).
    #[default]
    Waiting,
    /// The server has them as drives.
    Shared,
    /// The server refused every one of them.
    Refused,
    /// Withdrawn because the app asked.
    Stopped,
    /// Withdrawn after an error in the channel, until the next connection.
    Broken,
}

impl FolderState {
    fn code(self) -> u8 {
        self as u8
    }
    fn from_code(c: u8) -> Option<FolderState> {
        Some(match c {
            0 => FolderState::Waiting,
            1 => FolderState::Shared,
            2 => FolderState::Refused,
            3 => FolderState::Stopped,
            4 => FolderState::Broken,
            _ => return None,
        })
    }
}

/// How the session's sound is ([`Event::Sound`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SoundState {
    /// The server has no sound channel open (yet).
    #[default]
    Off,
    /// Sound plays when the server sends it.
    Ready,
    /// The server has no sound format MyXterm plays (16-bit PCM).
    NoFormat,
    /// This computer has no working sound output; tried again with a later sound.
    NoDevice,
    /// The helper switched the sound off after an error in its channel, until the next connection.
    Stopped,
}

impl SoundState {
    fn code(self) -> u8 {
        match self {
            SoundState::Off => 0,
            SoundState::Ready => 1,
            SoundState::NoFormat => 2,
            SoundState::NoDevice => 3,
            SoundState::Stopped => 4,
        }
    }
    fn from_code(c: u8) -> Option<SoundState> {
        Some(match c {
            0 => SoundState::Off,
            1 => SoundState::Ready,
            2 => SoundState::NoFormat,
            3 => SoundState::NoDevice,
            4 => SoundState::Stopped,
            _ => return None,
        })
    }
}

/// A Remote Desktop Gateway on the way to the computer (MS-TSGU, PROTO-106).
#[derive(Clone, PartialEq, Eq)]
pub struct GatewayRequest {
    /// The gateway's name: its certificate is checked against it and its pin is stored for it.
    pub host: String,
    pub port: u16,
    /// The computer's port. Its name is [`ConnectRequest::server_name`]; the gateway resolves it.
    pub target_port: u16,
    /// The gateway's pin, never the computer's.
    pub pin: Option<[u8; 32]>,
    /// Who signs in to the gateway.
    pub username: String,
    pub domain: String,
}

#[derive(Clone)]
pub struct ConnectRequest {
    /// The app carries the bytes (PROTO-113): the helper never dials and never learns an address, so `address_host` is
    /// empty and `address_port` 0. Never together with `gateway`.
    pub relayed: bool,
    /// Where the TCP connection goes (the gateway with one).
    pub address_host: String,
    pub address_port: u16,
    /// The session's host: the name the certificate is checked against and the pin is stored for (Q3.12).
    pub server_name: String,
    pub width: u16,
    pub height: u16,
    /// Desktop scale percent (100 = none).
    pub scale: u16,
    /// Require NLA, or offer NLA and TLS and let the server pick ([`crate::negotiation`]).
    pub policy: NlaPolicy,
    pub pin: Option<[u8; 32]>,
    pub username: String,
    pub domain: String,
    /// Don't advertise the graphics pipeline (MS-RDPEGFX): bitmap updates only. A per-session escape hatch; servers
    /// without another graphics path (GNOME Remote Desktop) then end the connection.
    pub legacy_graphics: bool,
    pub clipboard: ClipboardMode,
    /// The shared folders' names as the remote computer shows them, in order (at most
    /// [`MAX_SHARES`](crate::folders::MAX_SHARES)); empty: no drive is ever offered. Never a local path.
    pub folders: Vec<String>,
    pub sound: SoundMode,
    /// The keyboard layout the remote computer is told, by its Windows id ([`crate::layout`]).
    pub keyboard_layout: u32,
    /// The computer is reached through this gateway only, never directly.
    pub gateway: Option<GatewayRequest>,
}

impl std::fmt::Debug for ConnectRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectRequest")
            .field("relayed", &self.relayed)
            .field("address", &(&self.address_host, self.address_port))
            .field("server_name", &self.server_name)
            .field("size", &(self.width, self.height, self.scale))
            .field("policy", &self.policy)
            .field("pinned", &self.pin.is_some())
            .field("legacy_graphics", &self.legacy_graphics)
            .field("clipboard", &self.clipboard)
            .field("folders", &self.folders.len())
            .field("sound", &self.sound)
            .field("keyboard_layout", &self.keyboard_layout)
            .field("username", &self.username)
            .field(
                "gateway",
                &self
                    .gateway
                    .as_ref()
                    .map(|g| (&g.host, g.port, &g.username)),
            )
            .finish()
    }
}

/// A password on its way to the helper: zeroized on drop, never printed.
pub struct SecretText(pub Zeroizing<String>);

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// App → helper.
#[derive(Debug)]
pub enum Command {
    Hello {
        version: u16,
    },
    Connect(Box<ConnectRequest>),
    /// Set-1 scancode; `0xE0xx` = extended.
    Key {
        scancode: u16,
        down: bool,
    },
    Unicode {
        ch: char,
        down: bool,
    },
    MouseMove {
        x: u16,
        y: u16,
    },
    /// 0 left, 1 middle, 2 right, 3 X1, 4 X2.
    MouseButton {
        button: u8,
        down: bool,
    },
    /// 120 units = one notch.
    Wheel {
        vertical: bool,
        units: i16,
    },
    /// Key-up for every held key and button (focus loss).
    ReleaseAll,
    /// Lock-key state (on focus gain).
    SyncLocks {
        caps: bool,
        num: bool,
        scroll: bool,
    },
    Resize {
        width: u16,
        height: u16,
        scale: u16,
    },
    /// The desktop on several monitors from now on (PROTO-105), until the next [`Command::Resize`]. The answer is a
    /// [`Event::DesktopSize`] of all of them together, or [`Event::MonitorsUnavailable`].
    Monitors(crate::monitors::Layout),
    /// Hidden tab: ask the server to stop sending graphics; shown again: resume and repaint.
    Visible(bool),
    /// Mute or unmute the session's sound, at once. Without effect in a session without sound.
    Mute(bool),
    /// The answer to [`Event::NeedPassword`]: sent once per connection, only after the helper asked, carrying the
    /// helper's nonce. The helper discards a password that arrived before it asked or carries another nonce. Empty
    /// on the TLS-only path = no autologon: the server shows its own sign-in screen.
    Password {
        nonce: u64,
        secret: SecretText,
        /// The user said the account has no password: only then is an empty `secret` a sign-in ([`autologon`]).
        blank: bool,
    },
    /// The answer to [`Event::NeedGatewayPassword`]. A message of its own: a password for one of the two places can't be
    /// taken for the other's.
    GatewayPassword {
        nonce: u64,
        secret: SecretText,
    },
    /// The answer to [`Event::GatewayConsent`].
    GatewayConsent {
        nonce: u64,
        accept: bool,
    },
    Disconnect,
    /// The local clipboard holds text the user may paste remotely (no content: RDP_CLIPBOARD_R1 B6). The helper
    /// advertises it; the content is asked for with [`Event::NeedText`] only when the server wants it.
    ClipboardAvailable,
    /// Answer to [`Event::NeedText`]: the text (at most [`MAX_CLIPBOARD_TEXT`] bytes, never cut), or `None` = refused
    /// (pane no longer focused, text gone or too large).
    ClipboardText {
        id: u32,
        text: Option<String>,
    },
    /// Fetch bytes of remote file `index` of list `list` (at most [`MAX_CHUNK`]; one fetch at a time).
    FetchChunk {
        list: u32,
        index: u32,
        offset: u64,
        len: u32,
    },
    /// Offer local files to the remote clipboard (an explicit user act only: RDP_CLIPBOARD_R1 B5). `generation`
    /// identifies this offer in [`Event::NeedChunk`].
    OfferFiles {
        generation: u32,
        files: Vec<LocalFile>,
    },
    /// Withdraw the current file offer.
    WithdrawFiles,
    /// Answer to [`Event::NeedChunk`]: the bytes, or `None` = refused.
    FileChunk {
        stream: u32,
        data: Option<Vec<u8>>,
    },
    /// The answer to a folder request ([`crate::folders`]).
    Folder(crate::folders::Reply),
    /// Withdraw the shared folders for the rest of this connection.
    StopFolders,
    /// [`ConnectRequest::relayed`]: 1 to [`WIRE`]`.max` server bytes.
    Wire(Vec<u8>),
    /// This many of the helper's bytes went on to the server.
    WireAck {
        bytes: u32,
    },
    /// The server's side ended.
    WireEnd,
}

/// Helper → app.
#[derive(Debug, PartialEq, Eq)]
pub enum Event {
    HelloAck {
        version: u16,
    },
    Stage(Stage),
    Connected {
        width: u16,
        height: u16,
        nla: bool,
    },
    /// The desktop has a new size (reactivation after a resize): the framebuffer is reallocated, contents black.
    DesktopSize {
        width: u16,
        height: u16,
    },
    /// BGRA rows for `w x h` pixels at `x,y`, tightly packed. Read by the reader into the framebuffer directly
    /// (see [`read_event`]); never held as a value.
    Rect {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
    },
    /// End of a batch of rects: one UI wake-up.
    FrameEnd,
    CertUntrusted(Box<CertInfo>),
    CertChanged {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    Failed {
        kind: FailKind,
        phase: FailPhase,
        message: String,
    },
    Closed {
        reason: String,
    },
    /// A TLS connection of this session (the computer, its gateway or a handover) has the cipher of old Windows servers
    /// (BUG-323). Sent after the handshake; it stays so for the session.
    OldCipher,
    /// Dynamic resize is not available on this server: the pane scales locally.
    ResizeUnavailable,
    /// This server doesn't take the monitors of the last [`Command::Monitors`]; the desktop stays as it is.
    MonitorsUnavailable,
    /// The certificate is verified (OS trust or the pin): the helper now needs the password, for CredSSP (`nla`) or
    /// for the Client Info PDU (TLS without NLA, the server selected PROTOCOL_SSL). Sent on both paths. The app
    /// answers with [`Command::Password`]; no password exists in the helper before. `nla` is relayed from the
    /// cleartext X.224 selection: it picks which card the app shows, never whether a secret is released (that rests
    /// on the session's policy and the app's host record).
    NeedPassword {
        nonce: u64,
        nla: bool,
    },
    /// The handover finished (after `Stage(Redirecting)`): connected again, on the same address, with a new desktop
    /// of this size (black until drawn). No password was asked for.
    Redirected {
        width: u16,
        height: u16,
    },
    /// The remote pointer changed shape (issue #324). The helper names the closest standard cursor; the server's
    /// pointer bitmap never reaches the app. Sent only when the shape changes.
    Pointer(PointerShape),
    /// How the session's sound is; sent when it changes, only in a session that asked for sound.
    Sound(SoundState),
    /// The state of the shared folders changed. Only in a session that shares some.
    Folders(FolderState),
    /// The clipboard channel is up (the server supports it and the session allows it).
    ClipboardReady,
    /// Text the remote copied. At most [`MAX_CLIPBOARD_TEXT`] bytes; the app decides whether it reaches the OS clipboard.
    RemoteText(String),
    /// The remote copied text larger than [`MAX_CLIPBOARD_TEXT`]; it was not transferred.
    RemoteTextTooLarge,
    /// The server asks for the advertised local text; answer with [`Command::ClipboardText`] with the same id.
    NeedText {
        id: u32,
    },
    /// The remote copied files: metadata only, nothing is downloaded until the app asks.
    RemoteFiles {
        list: u32,
        files: Vec<RemoteFile>,
    },
    /// The remote copied more files than [`MAX_REMOTE_FILES`] (or names too long): nothing offered.
    RemoteFilesRefused {
        count: u32,
    },
    /// The bytes of the outstanding [`Command::FetchChunk`] (no more than asked).
    RemoteChunk {
        data: Vec<u8>,
    },
    /// The outstanding fetch failed (refused, timed out or the remote's clipboard changed).
    ChunkFailed,
    /// The server asks for bytes of offered file `index` of offer `generation`; answer with [`Command::FileChunk`].
    NeedChunk {
        generation: u32,
        stream: u32,
        index: u32,
        offset: u64,
        len: u32,
    },
    /// The helper refused the server a request for offered file `index` of offer `generation` (0 = no offer was
    /// current): the copy of that file on the remote can't finish. Why, for a specific message.
    ServeRefused {
        generation: u32,
        index: u32,
        why: ServeRefusal,
    },
    /// The gateway's certificate is unknown, or not the pinned one ([`GatewayRequest::pin`]): as [`Event::CertUntrusted`]
    /// and [`Event::CertChanged`] for the computer.
    GatewayCertUntrusted(Box<CertInfo>),
    GatewayCertChanged {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    /// The gateway's certificate is verified and it takes a password: answer with [`Command::GatewayPassword`].
    NeedGatewayPassword {
        nonce: u64,
    },
    /// The gateway's message, to be accepted before the connection goes on: answer with [`Command::GatewayConsent`].
    GatewayConsent {
        nonce: u64,
        text: String,
    },
    /// The gateway lets the user in, with these limits. The helper has already applied them.
    GatewayLimits(GatewayLimits),
}

/// What a gateway's policy takes away from the session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GatewayLimits {
    pub no_clipboard: bool,
    pub no_folders: bool,
    /// The session ends after this many minutes without a key or the mouse; 0: no limit.
    pub idle_minutes: u32,
}

/// Why the helper refused a server's request for a local file (see [`Event::ServeRefused`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeRefusal {
    /// The file isn't on offer any more (withdrawn, replaced by a newer copy, or never offered on that lock).
    NotOffered,
    /// The request was outside the offer: an index past the list.
    OutOfRange,
    /// The server asked for more pieces at once than the helper holds.
    TooManyRequests,
    /// This computer didn't read the piece in time.
    TimedOut,
}

impl ServeRefusal {
    fn code(self) -> u8 {
        match self {
            ServeRefusal::NotOffered => 1,
            ServeRefusal::OutOfRange => 2,
            ServeRefusal::TooManyRequests => 3,
            ServeRefusal::TimedOut => 4,
        }
    }

    fn from_code(c: u8) -> Option<ServeRefusal> {
        Some(match c {
            1 => ServeRefusal::NotOffered,
            2 => ServeRefusal::OutOfRange,
            3 => ServeRefusal::TooManyRequests,
            4 => ServeRefusal::TimedOut,
            _ => return None,
        })
    }
}

pub mod tag {
    pub const HELLO: u8 = 0x01;
    pub const CONNECT: u8 = 0x02;
    pub const KEY: u8 = 0x10;
    pub const UNICODE: u8 = 0x11;
    pub const MOUSE_MOVE: u8 = 0x12;
    pub const MOUSE_BUTTON: u8 = 0x13;
    pub const WHEEL: u8 = 0x14;
    pub const RELEASE_ALL: u8 = 0x15;
    pub const SYNC_LOCKS: u8 = 0x16;
    pub const RESIZE: u8 = 0x20;
    pub const VISIBLE: u8 = 0x21;
    pub const MUTE: u8 = 0x22;
    pub const MONITORS: u8 = 0x23;
    pub const PASSWORD: u8 = 0x17;
    pub const GATEWAY_PASSWORD: u8 = 0x18;
    pub const GATEWAY_ACCEPT: u8 = 0x19;
    pub const DISCONNECT: u8 = 0x30;
    pub const CLIPBOARD_AVAILABLE: u8 = 0x40;
    pub const CLIPBOARD_TEXT: u8 = 0x41;
    pub const FETCH_CHUNK: u8 = 0x42;
    pub const OFFER_FILES: u8 = 0x43;
    pub const WITHDRAW_FILES: u8 = 0x44;
    pub const FILE_CHUNK: u8 = 0x45;
    pub const FOLDER_REPLY: u8 = 0x46;
    pub const STOP_FOLDERS: u8 = 0x47;
    pub const WIRE: u8 = 0x48;
    pub const WIRE_ACK: u8 = 0x49;
    pub const WIRE_END: u8 = 0x4A;

    pub const HELLO_ACK: u8 = 0x81;
    pub const STAGE: u8 = 0x82;
    pub const CONNECTED: u8 = 0x83;
    pub const DESKTOP_SIZE: u8 = 0x84;
    pub const RECT: u8 = 0x85;
    pub const FRAME_END: u8 = 0x86;
    pub const CERT_UNTRUSTED: u8 = 0x87;
    pub const CERT_CHANGED: u8 = 0x88;
    pub const FAILED: u8 = 0x89;
    pub const CLOSED: u8 = 0x8A;
    pub const RESIZE_UNAVAILABLE: u8 = 0x8B;
    pub const NEED_PASSWORD: u8 = 0x8C;
    pub const REDIRECTED: u8 = 0x8D;
    pub const POINTER: u8 = 0x8E;
    pub const SOUND: u8 = 0x8F;
    pub const CLIPBOARD_READY: u8 = 0x90;
    pub const REMOTE_TEXT: u8 = 0x91;
    pub const REMOTE_TEXT_TOO_LARGE: u8 = 0x92;
    pub const NEED_TEXT: u8 = 0x93;
    pub const REMOTE_FILES: u8 = 0x94;
    pub const REMOTE_FILES_REFUSED: u8 = 0x95;
    pub const REMOTE_CHUNK: u8 = 0x96;
    pub const CHUNK_FAILED: u8 = 0x97;
    pub const NEED_CHUNK: u8 = 0x98;
    pub const SERVE_REFUSED: u8 = 0x99;
    // 0x9A to 0x9C and 0x9E: folder requests (`crate::folders`), which never become an `Event`.
    pub const FOLDERS: u8 = 0x9D;
    pub const MONITORS_UNAVAILABLE: u8 = 0x9F;
    pub const GATEWAY_CERT_UNTRUSTED: u8 = 0xA0;
    pub const GATEWAY_CERT_CHANGED: u8 = 0xA1;
    pub const NEED_GATEWAY_PASSWORD: u8 = 0xA2;
    pub const GATEWAY_CONSENT: u8 = 0xA3;
    pub const GATEWAY_LIMITS: u8 = 0xA4;
    pub const OLD_CIPHER: u8 = 0xA5;
    pub const WIRE_EVENT: u8 = 0xA6;
    pub const WIRE_ACK_EVENT: u8 = 0xA7;
}

/// RDP's own field codecs on top of the shared [`Writer`]: chunks, clipboard text, certificates.
trait WriterExt {
    fn chunk(&mut self, d: &[u8]) -> &mut Self;
    fn clip_text(&mut self, s: &str) -> &mut Self;
    fn cert(&mut self, c: &CertInfo) -> &mut Self;
}

impl WriterExt for Writer {
    /// A chunk: u32 length and the bytes (callers keep it within [`MAX_CHUNK`]).
    fn chunk(&mut self, d: &[u8]) -> &mut Self {
        self.u32(u32::try_from(d.len()).unwrap_or(u32::MAX));
        self.bytes(d)
    }
    /// Clipboard text: u32 length and the whole text, never cut (RDP_CLIPBOARD_R1 B6). Callers only build messages
    /// with text that [`clipboard_text_fits`]; anything longer fails to decode on the other side.
    fn clip_text(&mut self, s: &str) -> &mut Self {
        self.u32(u32::try_from(s.len()).unwrap_or(u32::MAX));
        self.bytes(s.as_bytes())
    }
    fn cert(&mut self, c: &CertInfo) -> &mut Self {
        self.str(&c.subject).str(&c.issuer);
        let n = c.sans.len().min(64);
        self.u8(n as u8);
        for s in &c.sans[..n] {
            self.str(s);
        }
        self.bool(c.not_before.is_some())
            .i64(c.not_before.unwrap_or(0))
            .bool(c.not_after.is_some())
            .i64(c.not_after.unwrap_or(0))
            .bytes(&c.sha256)
            .str(&c.error)
    }
}

/// RDP's own field codecs on top of the shared [`Reader`].
trait ReaderExt {
    fn chunk(&mut self) -> Result<Vec<u8>, DecodeError>;
    fn file_name(&mut self) -> Result<String, DecodeError>;
    fn clip_text(&mut self) -> Result<String, DecodeError>;
    fn cert(&mut self) -> Result<CertInfo, DecodeError>;
}

impl ReaderExt for Reader<'_> {
    fn chunk(&mut self) -> Result<Vec<u8>, DecodeError> {
        let n = self.u32()? as usize;
        if n > MAX_CHUNK {
            return Err(DecodeError("chunk too large"));
        }
        Ok(self.take(n)?.to_vec())
    }
    /// A file name: a [`Reader::str`] of at most [`MAX_FILE_NAME`] bytes.
    fn file_name(&mut self) -> Result<String, DecodeError> {
        let s = self.str()?;
        if s.is_empty() || s.len() > MAX_FILE_NAME {
            return Err(DecodeError("bad file name"));
        }
        Ok(s)
    }
    fn clip_text(&mut self) -> Result<String, DecodeError> {
        let n = self.u32()? as usize;
        if n > MAX_CLIPBOARD_TEXT {
            return Err(DecodeError("clipboard text too long"));
        }
        let s = std::str::from_utf8(self.take(n)?).map_err(|_| DecodeError("not UTF-8"))?;
        Ok(s.to_string())
    }
    fn cert(&mut self) -> Result<CertInfo, DecodeError> {
        let subject = self.str()?;
        let issuer = self.str()?;
        let n = usize::from(self.u8()?);
        if n > 64 {
            return Err(DecodeError("too many names"));
        }
        let mut sans = Vec::with_capacity(n);
        for _ in 0..n {
            sans.push(self.str()?);
        }
        let has_nb = self.bool()?;
        let nb = self.i64()?;
        let has_na = self.bool()?;
        let na = self.i64()?;
        let sha256 = self.fp()?;
        let error = self.str()?;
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

fn policy_code(p: NlaPolicy) -> u8 {
    match p {
        NlaPolicy::Require => 0,
        NlaPolicy::Prefer => 1,
    }
}

fn stage_code(s: Stage) -> u8 {
    match s {
        Stage::Connecting => 0,
        Stage::Tls => 1,
        Stage::Authenticating => 2,
        Stage::Negotiating => 3,
        Stage::Redirecting => 4,
        Stage::Gateway => 5,
    }
}

impl Command {
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        use tag::*;
        match self {
            Command::Hello { version } => {
                let mut w = Writer::new(HELLO);
                w.u16(*version);
                w.finish()
            }
            Command::Connect(r) => {
                let mut w = Writer::new(CONNECT);
                w.bool(r.relayed)
                    .str(&r.address_host)
                    .u16(r.address_port)
                    .str(&r.server_name)
                    .u16(r.width)
                    .u16(r.height)
                    .u16(r.scale)
                    .u8(policy_code(r.policy))
                    .bool(r.pin.is_some())
                    .bytes(&r.pin.unwrap_or([0; 32]))
                    .str(&r.username)
                    .str(&r.domain)
                    .bool(r.legacy_graphics)
                    .u8(r.clipboard.code())
                    .u8(r.folders.len().min(crate::folders::MAX_SHARES) as u8);
                for name in r.folders.iter().take(crate::folders::MAX_SHARES) {
                    w.str(name);
                }
                w.u32(r.keyboard_layout)
                    .u8(r.sound.code())
                    .bool(r.gateway.is_some());
                if let Some(g) = &r.gateway {
                    w.str(&g.host)
                        .u16(g.port)
                        .u16(g.target_port)
                        .bool(g.pin.is_some())
                        .bytes(&g.pin.unwrap_or([0; 32]))
                        .str(&g.username)
                        .str(&g.domain);
                }
                w.finish()
            }
            Command::Key { scancode, down } => {
                let mut w = Writer::new(KEY);
                w.u16(*scancode).bool(*down);
                w.finish()
            }
            Command::Unicode { ch, down } => {
                let mut w = Writer::new(UNICODE);
                w.u32(*ch as u32).bool(*down);
                w.finish()
            }
            Command::MouseMove { x, y } => {
                let mut w = Writer::new(MOUSE_MOVE);
                w.u16(*x).u16(*y);
                w.finish()
            }
            Command::MouseButton { button, down } => {
                let mut w = Writer::new(MOUSE_BUTTON);
                w.u8(*button).bool(*down);
                w.finish()
            }
            Command::Wheel { vertical, units } => {
                let mut w = Writer::new(WHEEL);
                w.bool(*vertical).i16(*units);
                w.finish()
            }
            Command::ReleaseAll => Writer::new(RELEASE_ALL).finish(),
            Command::SyncLocks { caps, num, scroll } => {
                let mut w = Writer::new(SYNC_LOCKS);
                w.bool(*caps).bool(*num).bool(*scroll);
                w.finish()
            }
            Command::Resize {
                width,
                height,
                scale,
            } => {
                let mut w = Writer::new(RESIZE);
                w.u16(*width).u16(*height).u16(*scale);
                w.finish()
            }
            Command::Monitors(l) => {
                let mut w = Writer::new(MONITORS);
                w.u8(l.monitors().len() as u8); // at most MAX_MONITORS
                for m in l.monitors() {
                    w.u32(m.x as u32).u32(m.y as u32);
                    w.u16(m.w).u16(m.h).u16(m.scale);
                }
                w.finish()
            }
            Command::Visible(v) => {
                let mut w = Writer::new(VISIBLE);
                w.bool(*v);
                w.finish()
            }
            Command::Mute(v) => {
                let mut w = Writer::new(MUTE);
                w.bool(*v);
                w.finish()
            }
            Command::Password {
                nonce,
                secret: p,
                blank,
            } => {
                let mut w = Writer::new(PASSWORD);
                w.u64(*nonce).bool(*blank);
                w.str(&p.0);
                w.finish()
            }
            Command::GatewayPassword { nonce, secret } => {
                let mut w = Writer::new(GATEWAY_PASSWORD);
                w.u64(*nonce).str(&secret.0);
                w.finish()
            }
            Command::GatewayConsent { nonce, accept } => {
                let mut w = Writer::new(GATEWAY_ACCEPT);
                w.u64(*nonce).bool(*accept);
                w.finish()
            }
            Command::Disconnect => Writer::new(DISCONNECT).finish(),
            Command::ClipboardAvailable => Writer::new(CLIPBOARD_AVAILABLE).finish(),
            Command::FetchChunk {
                list,
                index,
                offset,
                len,
            } => {
                let mut w = Writer::new(FETCH_CHUNK);
                w.u32(*list).u32(*index).u64(*offset).u32(*len);
                w.finish()
            }
            Command::OfferFiles { generation, files } => {
                let mut w = Writer::new(OFFER_FILES);
                w.u32(*generation).u32(files.len() as u32);
                for f in files {
                    w.str(&f.name).u64(f.size).u64(f.mtime);
                }
                w.finish()
            }
            Command::WithdrawFiles => Writer::new(WITHDRAW_FILES).finish(),
            Command::FileChunk { stream, data } => {
                let mut w = Writer::new(FILE_CHUNK);
                w.u32(*stream).bool(data.is_some());
                if let Some(d) = data {
                    w.chunk(d);
                }
                w.finish()
            }
            Command::Folder(reply) => {
                let mut w = Writer::new(FOLDER_REPLY);
                reply.write(&mut w);
                w.finish()
            }
            Command::StopFolders => Writer::new(STOP_FOLDERS).finish(),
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
            Command::ClipboardText { id, text } => {
                let mut w = Writer::new(CLIPBOARD_TEXT);
                w.u32(*id).bool(text.is_some());
                if let Some(t) = text {
                    w.clip_text(t);
                }
                w.finish()
            }
        }
    }

    pub fn decode(tag: u8, payload: &[u8]) -> Result<Command, DecodeError> {
        let mut r = Reader::new(payload);
        let c = match tag {
            tag::HELLO => Command::Hello { version: r.u16()? },
            tag::CONNECT => {
                let relayed = r.bool()?;
                let address_host = r.str()?;
                let address_port = r.u16()?;
                let server_name = r.str()?;
                let width = r.u16()?;
                let height = r.u16()?;
                let scale = r.u16()?;
                let policy = match r.u8()? {
                    0 => NlaPolicy::Require,
                    1 => NlaPolicy::Prefer,
                    _ => return Err(DecodeError("bad policy")),
                };
                let has_pin = r.bool()?;
                let pin = r.fp()?;
                let username = r.str()?;
                let domain = r.str()?;
                let legacy_graphics = r.bool()?;
                let clipboard =
                    ClipboardMode::from_code(r.u8()?).ok_or(DecodeError("bad clipboard mode"))?;
                let n = usize::from(r.u8()?);
                if n > crate::folders::MAX_SHARES {
                    return Err(DecodeError("too many folders"));
                }
                let folders = (0..n).map(|_| r.str()).collect::<Result<_, _>>()?;
                let keyboard_layout = r.u32()?;
                let sound = SoundMode::from_code(r.u8()?).ok_or(DecodeError("bad sound mode"))?;
                let gateway = if r.bool()? {
                    let (host, port, target_port) = (r.str()?, r.u16()?, r.u16()?);
                    let (has_pin, pin) = (r.bool()?, r.fp()?);
                    Some(GatewayRequest {
                        host,
                        port,
                        target_port,
                        pin: has_pin.then_some(pin),
                        username: r.str()?,
                        domain: r.str()?,
                    })
                } else {
                    None
                };
                Command::Connect(Box::new(ConnectRequest {
                    relayed,
                    address_host,
                    address_port,
                    server_name,
                    width,
                    height,
                    scale,
                    policy,
                    pin: has_pin.then_some(pin),
                    username,
                    domain,
                    legacy_graphics,
                    clipboard,
                    folders,
                    sound,
                    keyboard_layout,
                    gateway,
                }))
            }
            tag::KEY => Command::Key {
                scancode: r.u16()?,
                down: r.bool()?,
            },
            tag::UNICODE => Command::Unicode {
                ch: char::from_u32(r.u32()?).ok_or(DecodeError("bad char"))?,
                down: r.bool()?,
            },
            tag::MOUSE_MOVE => Command::MouseMove {
                x: r.u16()?,
                y: r.u16()?,
            },
            tag::MOUSE_BUTTON => {
                let button = r.u8()?;
                if button > 4 {
                    return Err(DecodeError("bad button"));
                }
                Command::MouseButton {
                    button,
                    down: r.bool()?,
                }
            }
            tag::WHEEL => Command::Wheel {
                vertical: r.bool()?,
                units: r.i16()?,
            },
            tag::RELEASE_ALL => Command::ReleaseAll,
            tag::SYNC_LOCKS => Command::SyncLocks {
                caps: r.bool()?,
                num: r.bool()?,
                scroll: r.bool()?,
            },
            tag::RESIZE => Command::Resize {
                width: r.u16()?,
                height: r.u16()?,
                scale: r.u16()?,
            },
            tag::MONITORS => {
                let n = usize::from(r.u8()?);
                if n > crate::monitors::MAX_MONITORS {
                    return Err(DecodeError("too many monitors"));
                }
                let mut all = Vec::with_capacity(n);
                for _ in 0..n {
                    all.push(crate::monitors::Monitor {
                        x: r.u32()? as i32,
                        y: r.u32()? as i32,
                        w: r.u16()?,
                        h: r.u16()?,
                        scale: r.u16()?,
                    });
                }
                let layout = crate::monitors::Layout::new(all);
                Command::Monitors(layout.map_err(|_| DecodeError("bad monitors"))?)
            }
            tag::VISIBLE => Command::Visible(r.bool()?),
            tag::MUTE => Command::Mute(r.bool()?),
            tag::PASSWORD => {
                let nonce = r.u64()?;
                let blank = r.bool()?;
                Command::Password {
                    nonce,
                    blank,
                    secret: SecretText(Zeroizing::new(r.str()?)),
                }
            }
            tag::GATEWAY_PASSWORD => Command::GatewayPassword {
                nonce: r.u64()?,
                secret: SecretText(Zeroizing::new(r.str()?)),
            },
            tag::GATEWAY_ACCEPT => Command::GatewayConsent {
                nonce: r.u64()?,
                accept: r.bool()?,
            },
            tag::DISCONNECT => Command::Disconnect,
            tag::CLIPBOARD_AVAILABLE => Command::ClipboardAvailable,
            tag::FETCH_CHUNK => {
                let list = r.u32()?;
                let index = r.u32()?;
                let offset = r.u64()?;
                let len = r.u32()?;
                if len == 0 || len as usize > MAX_CHUNK {
                    return Err(DecodeError("bad chunk length"));
                }
                Command::FetchChunk {
                    list,
                    index,
                    offset,
                    len,
                }
            }
            tag::OFFER_FILES => {
                let generation = r.u32()?;
                let n = r.u32()? as usize;
                if n == 0 || n > MAX_OFFER_FILES {
                    return Err(DecodeError("bad file count"));
                }
                let mut files = Vec::with_capacity(n);
                for _ in 0..n {
                    files.push(LocalFile {
                        name: r.file_name()?,
                        size: r.u64()?,
                        mtime: r.u64()?,
                    });
                }
                Command::OfferFiles { generation, files }
            }
            tag::WITHDRAW_FILES => Command::WithdrawFiles,
            tag::FILE_CHUNK => {
                let stream = r.u32()?;
                let data = if r.bool()? { Some(r.chunk()?) } else { None };
                Command::FileChunk { stream, data }
            }
            tag::FOLDER_REPLY => {
                Command::Folder(crate::folders::Reply::read(&mut r, payload.len())?)
            }
            tag::STOP_FOLDERS => Command::StopFolders,
            tag::WIRE => {
                if payload.is_empty() || payload.len() > self::WIRE.max as usize {
                    return Err(DecodeError("wire frame size"));
                }
                Command::Wire(r.take(payload.len())?.to_vec())
            }
            tag::WIRE_ACK => Command::WireAck { bytes: r.u32()? },
            tag::WIRE_END => Command::WireEnd,
            tag::CLIPBOARD_TEXT => {
                let id = r.u32()?;
                let text = if r.bool()? {
                    Some(r.clip_text()?)
                } else {
                    None
                };
                Command::ClipboardText { id, text }
            }
            _ => return Err(DecodeError("unknown command")),
        };
        r.end()?;
        Ok(c)
    }
}

impl Event {
    /// Encodes everything except [`Event::Rect`], whose pixel rows follow the header ([`write_rect`]).
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        use tag::*;
        match self {
            Event::HelloAck { version } => {
                let mut w = Writer::new(HELLO_ACK);
                w.u16(*version);
                w.finish()
            }
            Event::Stage(s) => {
                let mut w = Writer::new(STAGE);
                w.u8(stage_code(*s));
                w.finish()
            }
            Event::Connected { width, height, nla } => {
                let mut w = Writer::new(CONNECTED);
                w.u16(*width).u16(*height).bool(*nla);
                w.finish()
            }
            Event::DesktopSize { width, height } => {
                let mut w = Writer::new(DESKTOP_SIZE);
                w.u16(*width).u16(*height);
                w.finish()
            }
            Event::Rect { x, y, w: rw, h } => {
                let mut w = Writer::new(RECT);
                w.u16(*x).u16(*y).u16(*rw).u16(*h);
                w.finish()
            }
            Event::FrameEnd => Writer::new(FRAME_END).finish(),
            Event::CertUntrusted(c) => {
                let mut w = Writer::new(CERT_UNTRUSTED);
                w.cert(c);
                w.finish()
            }
            Event::CertChanged { pinned, presented } => {
                let mut w = Writer::new(CERT_CHANGED);
                w.bytes(pinned).cert(presented);
                w.finish()
            }
            Event::Failed {
                kind,
                phase,
                message,
            } => {
                let mut w = Writer::new(FAILED);
                w.u8(kind.code()).u8(phase.code()).str(message);
                w.finish()
            }
            Event::Closed { reason } => {
                let mut w = Writer::new(CLOSED);
                w.str(reason);
                w.finish()
            }
            Event::OldCipher => Writer::new(OLD_CIPHER).finish(),
            Event::ResizeUnavailable => Writer::new(RESIZE_UNAVAILABLE).finish(),
            Event::MonitorsUnavailable => Writer::new(MONITORS_UNAVAILABLE).finish(),
            Event::NeedPassword { nonce, nla } => {
                let mut w = Writer::new(NEED_PASSWORD);
                w.u64(*nonce).bool(*nla);
                w.finish()
            }
            Event::Redirected { width, height } => {
                let mut w = Writer::new(REDIRECTED);
                w.u16(*width).u16(*height);
                w.finish()
            }
            Event::Pointer(shape) => {
                let mut w = Writer::new(POINTER);
                w.u8(shape.code());
                w.finish()
            }
            Event::Sound(state) => {
                let mut w = Writer::new(SOUND);
                w.u8(state.code());
                w.finish()
            }
            Event::Folders(state) => {
                let mut w = Writer::new(FOLDERS);
                w.u8(state.code());
                w.finish()
            }
            Event::ClipboardReady => Writer::new(CLIPBOARD_READY).finish(),
            Event::RemoteText(t) => {
                let mut w = Writer::new(REMOTE_TEXT);
                w.clip_text(t);
                w.finish()
            }
            Event::RemoteTextTooLarge => Writer::new(REMOTE_TEXT_TOO_LARGE).finish(),
            Event::NeedText { id } => {
                let mut w = Writer::new(NEED_TEXT);
                w.u32(*id);
                w.finish()
            }
            Event::RemoteFiles { list, files } => {
                let mut w = Writer::new(REMOTE_FILES);
                w.u32(*list).u32(files.len() as u32);
                for f in files {
                    w.u32(f.index)
                        .str(&f.name)
                        .bool(f.size.is_some())
                        .u64(f.size.unwrap_or(0))
                        .bool(f.dir)
                        .bool(f.nested);
                }
                w.finish()
            }
            Event::RemoteFilesRefused { count } => {
                let mut w = Writer::new(REMOTE_FILES_REFUSED);
                w.u32(*count);
                w.finish()
            }
            Event::RemoteChunk { data } => {
                let mut w = Writer::new(REMOTE_CHUNK);
                w.chunk(data);
                w.finish()
            }
            Event::ChunkFailed => Writer::new(CHUNK_FAILED).finish(),
            Event::NeedChunk {
                generation,
                stream,
                index,
                offset,
                len,
            } => {
                let mut w = Writer::new(NEED_CHUNK);
                w.u32(*generation)
                    .u32(*stream)
                    .u32(*index)
                    .u64(*offset)
                    .u32(*len);
                w.finish()
            }
            Event::ServeRefused {
                generation,
                index,
                why,
            } => {
                let mut w = Writer::new(SERVE_REFUSED);
                w.u32(*generation).u32(*index).u8(why.code());
                w.finish()
            }
            Event::GatewayCertUntrusted(c) => {
                let mut w = Writer::new(GATEWAY_CERT_UNTRUSTED);
                w.cert(c);
                w.finish()
            }
            Event::GatewayCertChanged { pinned, presented } => {
                let mut w = Writer::new(GATEWAY_CERT_CHANGED);
                w.bytes(pinned).cert(presented);
                w.finish()
            }
            Event::NeedGatewayPassword { nonce } => {
                let mut w = Writer::new(NEED_GATEWAY_PASSWORD);
                w.u64(*nonce);
                w.finish()
            }
            Event::GatewayConsent { nonce, text } => {
                let mut w = Writer::new(GATEWAY_CONSENT);
                w.u64(*nonce).clip_text(text);
                w.finish()
            }
            Event::GatewayLimits(l) => {
                let mut w = Writer::new(GATEWAY_LIMITS);
                w.bool(l.no_clipboard)
                    .bool(l.no_folders)
                    .u32(l.idle_minutes);
                w.finish()
            }
        }
    }

    /// Decodes a non-rect event. Rects are handled by [`read_event`] because their payload is pixel data.
    pub fn decode(tag: u8, payload: &[u8]) -> Result<Event, DecodeError> {
        let mut r = Reader::new(payload);
        let e = match tag {
            tag::HELLO_ACK => Event::HelloAck { version: r.u16()? },
            tag::STAGE => Event::Stage(match r.u8()? {
                0 => Stage::Connecting,
                1 => Stage::Tls,
                2 => Stage::Authenticating,
                3 => Stage::Negotiating,
                4 => Stage::Redirecting,
                5 => Stage::Gateway,
                _ => return Err(DecodeError("bad stage")),
            }),
            tag::CONNECTED => Event::Connected {
                width: r.u16()?,
                height: r.u16()?,
                nla: r.bool()?,
            },
            tag::DESKTOP_SIZE => Event::DesktopSize {
                width: r.u16()?,
                height: r.u16()?,
            },
            tag::FRAME_END => Event::FrameEnd,
            tag::CERT_UNTRUSTED => Event::CertUntrusted(Box::new(r.cert()?)),
            tag::CERT_CHANGED => {
                let pinned = r.fp()?;
                Event::CertChanged {
                    pinned,
                    presented: Box::new(r.cert()?),
                }
            }
            tag::FAILED => Event::Failed {
                kind: FailKind::from_code(r.u8()?).ok_or(DecodeError("bad failure kind"))?,
                phase: FailPhase::from_code(r.u8()?).ok_or(DecodeError("bad failure phase"))?,
                message: r.str()?,
            },
            tag::CLOSED => Event::Closed { reason: r.str()? },
            tag::OLD_CIPHER => Event::OldCipher,
            tag::RESIZE_UNAVAILABLE => Event::ResizeUnavailable,
            tag::MONITORS_UNAVAILABLE => Event::MonitorsUnavailable,
            tag::NEED_PASSWORD => Event::NeedPassword {
                nonce: r.u64()?,
                nla: r.bool()?,
            },
            tag::REDIRECTED => Event::Redirected {
                width: r.u16()?,
                height: r.u16()?,
            },
            tag::POINTER => Event::Pointer(
                PointerShape::from_code(r.u8()?).ok_or(DecodeError("bad pointer shape"))?,
            ),
            tag::SOUND => {
                Event::Sound(SoundState::from_code(r.u8()?).ok_or(DecodeError("bad sound state"))?)
            }
            tag::FOLDERS => Event::Folders(
                FolderState::from_code(r.u8()?).ok_or(DecodeError("bad folder state"))?,
            ),
            tag::CLIPBOARD_READY => Event::ClipboardReady,
            tag::REMOTE_TEXT => Event::RemoteText(r.clip_text()?),
            tag::REMOTE_TEXT_TOO_LARGE => Event::RemoteTextTooLarge,
            tag::NEED_TEXT => Event::NeedText { id: r.u32()? },
            tag::REMOTE_FILES => {
                let list = r.u32()?;
                let n = r.u32()? as usize;
                if n == 0 || n > MAX_REMOTE_FILES {
                    return Err(DecodeError("bad file count"));
                }
                let mut files = Vec::with_capacity(n);
                for _ in 0..n {
                    let index = r.u32()?;
                    let name = r.file_name()?;
                    let has_size = r.bool()?;
                    let size = r.u64()?;
                    files.push(RemoteFile {
                        index,
                        name,
                        size: has_size.then_some(size),
                        dir: r.bool()?,
                        nested: r.bool()?,
                    });
                }
                Event::RemoteFiles { list, files }
            }
            tag::REMOTE_FILES_REFUSED => Event::RemoteFilesRefused { count: r.u32()? },
            tag::REMOTE_CHUNK => Event::RemoteChunk { data: r.chunk()? },
            tag::CHUNK_FAILED => Event::ChunkFailed,
            tag::NEED_CHUNK => {
                let generation = r.u32()?;
                let stream = r.u32()?;
                let index = r.u32()?;
                let offset = r.u64()?;
                let len = r.u32()?;
                if len as usize > MAX_CHUNK {
                    return Err(DecodeError("bad chunk length"));
                }
                Event::NeedChunk {
                    generation,
                    stream,
                    index,
                    offset,
                    len,
                }
            }
            tag::SERVE_REFUSED => Event::ServeRefused {
                generation: r.u32()?,
                index: r.u32()?,
                why: ServeRefusal::from_code(r.u8()?).ok_or(DecodeError("bad refusal"))?,
            },
            tag::GATEWAY_CERT_UNTRUSTED => Event::GatewayCertUntrusted(Box::new(r.cert()?)),
            tag::GATEWAY_CERT_CHANGED => Event::GatewayCertChanged {
                pinned: r.fp()?,
                presented: Box::new(r.cert()?),
            },
            tag::NEED_GATEWAY_PASSWORD => Event::NeedGatewayPassword { nonce: r.u64()? },
            tag::GATEWAY_CONSENT => {
                let nonce = r.u64()?;
                let text = r.clip_text()?;
                if text.is_empty() || text.len() > MAX_CONSENT {
                    return Err(DecodeError("bad gateway message"));
                }
                Event::GatewayConsent { nonce, text }
            }
            tag::GATEWAY_LIMITS => Event::GatewayLimits(GatewayLimits {
                no_clipboard: r.bool()?,
                no_folders: r.bool()?,
                idle_minutes: r.u32()?,
            }),
            _ => return Err(DecodeError("unknown event")),
        };
        r.end()?;
        Ok(e)
    }
}

/// Reads a whole command (the helper side). `Ok(None)` at end of stream. The scratch buffer is wiped before and
/// after use, so a Password frame's bytes never stay in it.
pub fn read_command(
    r: &mut impl Read,
    scratch: &mut Zeroizing<Vec<u8>>,
) -> io::Result<Option<Command>> {
    myxterm_remote_display::pipe::read_frame(r, scratch, Command::decode)
}

/// Writes one rect: header, then `h` rows of `w * 4` bytes from `rows` (stride `stride` bytes). The caller has
/// already split it so `8 + w * h * 4 < MAX_MESSAGE` ([`strip_rows`]).
pub fn write_rect(
    out: &mut impl Write,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    rows: &[u8],
    stride: usize,
) -> io::Result<()> {
    myxterm_remote_display::pipe::write_rect(out, tag::RECT, x, y, w, h, rows, stride)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(bytes: &[u8]) -> (u8, Vec<u8>) {
        let mut rd = bytes;
        let (tag, len) = read_header(&mut rd).unwrap().unwrap();
        assert_eq!(rd.len(), len, "length prefix covers the payload exactly");
        (tag, rd.to_vec())
    }

    fn two_monitors() -> crate::monitors::Layout {
        let m = |x, y, scale| crate::monitors::Monitor {
            x,
            y,
            w: 1920,
            h: 1080,
            scale,
        };
        crate::monitors::Layout::new(vec![m(0, 0, 100), m(-1920, -40, 150)]).expect("layout")
    }

    /// The helper checks the monitors again: what breaks the rules never reaches a server.
    #[test]
    fn monitors_that_break_the_rules_are_refused() {
        let good = Command::Monitors(two_monitors()).encode();
        let body = good.len() - 1;
        assert!(Command::decode(good[4], &good[5..]).is_ok());
        // The second monitor's position, then its scale, then the count.
        for (at, v) in [
            (body - 13, 1u8),
            (body - 1, 9),
            (body - 28, 1),
            (body - 28, 200),
        ] {
            let mut bad = good.clone();
            bad[at] = v;
            assert!(Command::decode(bad[4], &bad[5..]).is_err(), "{at} {v}");
        }
    }

    #[test]
    fn commands_round_trip() {
        let req = ConnectRequest {
            relayed: false,
            address_host: "127.0.0.1".into(),
            address_port: 40000,
            server_name: "win.example.test".into(),
            width: 1280,
            height: 800,
            scale: 100,
            policy: NlaPolicy::Require,
            pin: Some([9; 32]),
            username: "alice".into(),
            domain: "LAB".into(),
            legacy_graphics: true,
            clipboard: ClipboardMode::TextAndFiles,
            folders: vec!["Reports".into(), "Работа".into()],
            sound: SoundMode::Muted,
            keyboard_layout: 0x419,
            gateway: None,
        };
        let all = [
            Command::Hello { version: VERSION },
            Command::Connect(Box::new(req)),
            Command::Key {
                scancode: 0xE04B,
                down: true,
            },
            Command::Unicode {
                ch: 'ж',
                down: false,
            },
            Command::MouseMove { x: 10, y: 20 },
            Command::MouseButton {
                button: 2,
                down: true,
            },
            Command::Wheel {
                vertical: true,
                units: -120,
            },
            Command::ReleaseAll,
            Command::SyncLocks {
                caps: true,
                num: false,
                scroll: false,
            },
            Command::Resize {
                width: 1920,
                height: 1080,
                scale: 100,
            },
            Command::Monitors(two_monitors()),
            Command::Visible(false),
            Command::Mute(true),
            Command::Mute(false),
            Command::Disconnect,
            Command::ClipboardAvailable,
            Command::ClipboardText { id: 7, text: None },
            Command::ClipboardText {
                id: 8,
                text: Some(String::new()),
            },
            Command::ClipboardText {
                id: 9,
                text: Some("héllo\r\nwörld 🙂".into()),
            },
            Command::FetchChunk {
                list: 3,
                index: 2,
                offset: u64::MAX - 5,
                len: MAX_CHUNK as u32,
            },
            Command::OfferFiles {
                generation: 4,
                files: vec![LocalFile {
                    name: "a.txt".into(),
                    size: 10,
                    mtime: 1_700_000_000,
                }],
            },
            Command::WithdrawFiles,
            Command::StopFolders,
            Command::Wire(vec![3, 0, 0, 19]),
            Command::Wire(vec![1; WIRE.max as usize]),
            Command::WireAck { bytes: 70_000 },
            Command::WireEnd,
            Command::FileChunk {
                stream: 1,
                data: None,
            },
            Command::FileChunk {
                stream: 2,
                data: Some(vec![0, 1, 2]),
            },
        ];
        for c in all {
            let bytes = c.encode();
            let (tag, payload) = frame(&bytes);
            let back = Command::decode(tag, &payload).unwrap();
            assert_eq!(format!("{c:?}"), format!("{back:?}"));
        }
    }

    /// PROTO-113: a relayed session names no address on the pipe, and a wire frame is never empty or past its limit.
    #[test]
    fn a_relayed_request_and_its_bytes_travel_and_nothing_larger() {
        let empty = Command::Wire(Vec::new()).encode();
        assert!(Command::decode(empty[4], &empty[5..]).is_err());
        let over = Command::Wire(vec![0; WIRE.max as usize + 1]).encode();
        assert!(Command::decode(over[4], &over[5..]).is_err());
        for t in [tag::WIRE_EVENT, tag::WIRE_ACK_EVENT] {
            assert!(WIRE.is_event(t));
            assert!(!crate::folders::Assembler::is_message(t));
            assert!(Event::decode(t, &[1, 0, 0, 0]).is_err(), "never an event");
        }
    }

    /// Issue #471: an empty answer is a sign-in only inside NLA and only when the user said the account has none.
    #[test]
    fn an_empty_password_signs_in_only_when_it_was_meant() {
        assert_eq!(autologon(true, false, false), Some(true));
        assert_eq!(autologon(true, true, true), Some(true));
        assert_eq!(autologon(true, true, false), None, "NLA: refused");
        assert_eq!(autologon(false, false, false), Some(true));
        assert_eq!(autologon(false, true, false), Some(false), "own screen");
        assert_eq!(autologon(false, true, true), Some(false), "own screen");
        let pw = Command::Password {
            nonce: 7,
            secret: SecretText(Zeroizing::new(String::new())),
            blank: true,
        };
        let (tag, payload) = frame(&pw.encode());
        assert!(matches!(
            Command::decode(tag, &payload).unwrap(),
            Command::Password { blank: true, nonce: 7, secret } if secret.0.is_empty()
        ));
    }

    #[test]
    fn the_read_buffer_keeps_no_password_bytes() {
        let pw = Command::Password {
            nonce: 1,
            secret: SecretText(Zeroizing::new("tail-of-a-long-password".into())),
            blank: false,
        };
        let bytes = pw.encode();
        let mut scratch = Zeroizing::new(Vec::new());
        let got = read_command(&mut &bytes[..], &mut scratch).unwrap();
        assert!(matches!(got, Some(Command::Password { .. })));
        let needle = b"tail-of-a-long-password";
        assert!(
            !scratch.windows(needle.len()).any(|w| w == needle),
            "password bytes left in the buffer"
        );
        assert!(scratch.iter().all(|b| *b == 0));
    }

    /// The sound mode is the byte before the gateway's: every known one arrives, an unknown one refuses the request.
    #[test]
    fn the_sound_mode_travels_with_the_request() {
        let bytes = |sound| {
            let req = ConnectRequest {
                relayed: false,
                address_host: "h".into(),
                address_port: 1,
                server_name: "h".into(),
                width: 800,
                height: 600,
                scale: 100,
                policy: NlaPolicy::Prefer,
                pin: None,
                username: String::new(),
                domain: String::new(),
                legacy_graphics: false,
                clipboard: ClipboardMode::Off,
                folders: Vec::new(),
                sound,
                keyboard_layout: crate::layout::US,
                gateway: None,
            };
            frame(&Command::Connect(Box::new(req)).encode()).1
        };
        assert_eq!(SoundMode::default(), SoundMode::Off);
        for mode in [SoundMode::Off, SoundMode::On, SoundMode::Muted] {
            match Command::decode(tag::CONNECT, &bytes(mode)).unwrap() {
                Command::Connect(r) => assert_eq!(r.sound, mode),
                other => panic!("{other:?}"),
            }
        }
        let mut p = bytes(SoundMode::On);
        let at = p.len() - 2;
        p[at] = 3;
        assert!(Command::decode(tag::CONNECT, &p).is_err());
        let mut p = bytes(SoundMode::On);
        p.pop();
        assert!(Command::decode(tag::CONNECT, &p).is_err());
    }

    /// PROTO-106: the gateway travels with the request, each password under its own tag, and no debug text has one.
    #[test]
    fn a_gateway_travels_whole_and_its_password_is_a_message_of_its_own() {
        let gateway = GatewayRequest {
            host: "gw.example.test".into(),
            port: 443,
            target_port: 3390,
            pin: Some([4; 32]),
            username: "gw-user".into(),
            domain: "EDGE".into(),
        };
        for pin in [None, Some([4; 32])] {
            let want = GatewayRequest {
                pin,
                ..gateway.clone()
            };
            let req = ConnectRequest {
                relayed: false,
                address_host: "gw.example.test".into(),
                address_port: 443,
                server_name: "pc.example.test".into(),
                width: 800,
                height: 600,
                scale: 100,
                policy: NlaPolicy::Require,
                pin: None,
                username: "alice".into(),
                domain: String::new(),
                legacy_graphics: false,
                clipboard: ClipboardMode::Off,
                folders: Vec::new(),
                sound: SoundMode::Off,
                keyboard_layout: crate::layout::US,
                gateway: Some(want.clone()),
            };
            let (tag, payload) = frame(&Command::Connect(Box::new(req)).encode());
            match Command::decode(tag, &payload).unwrap() {
                Command::Connect(r) => assert!(r.gateway == Some(want)),
                other => panic!("{other:?}"),
            }
            // Cut anywhere, it is refused.
            for n in 0..payload.len() {
                assert!(Command::decode(tag, &payload[..n]).is_err(), "{n}");
            }
        }
        let secret = || SecretText(Zeroizing::new("for-the-gateway".into()));
        let pw = Command::GatewayPassword {
            nonce: 5,
            secret: secret(),
        };
        assert!(!format!("{pw:?}").contains("for-the"));
        let (tag, payload) = frame(&pw.encode());
        assert_ne!(tag, tag::PASSWORD);
        assert!(matches!(
            Command::decode(tag, &payload).unwrap(),
            Command::GatewayPassword { nonce: 5, secret } if *secret.0 == *"for-the-gateway"
        ));
        let (tag, payload) = frame(
            &Command::GatewayConsent {
                nonce: 6,
                accept: true,
            }
            .encode(),
        );
        assert!(matches!(
            Command::decode(tag, &payload).unwrap(),
            Command::GatewayConsent {
                nonce: 6,
                accept: true
            }
        ));
    }

    #[test]
    fn gateway_events_round_trip_and_a_message_beyond_the_limit_is_refused() {
        let cert = CertInfo {
            subject: "CN=gw".into(),
            issuer: "CN=ca".into(),
            sans: vec!["gw.example.test".into()],
            not_before: Some(1),
            not_after: None,
            sha256: [8; 32],
            error: "unknown issuer".into(),
        };
        let consent = |n| Event::GatewayConsent {
            nonce: 9,
            text: "я".repeat(n / 2),
        };
        for e in [
            Event::Stage(Stage::Gateway),
            Event::GatewayCertUntrusted(Box::new(cert.clone())),
            Event::GatewayCertChanged {
                pinned: [1; 32],
                presented: Box::new(cert),
            },
            Event::NeedGatewayPassword { nonce: u64::MAX },
            consent(MAX_CONSENT),
            Event::GatewayLimits(GatewayLimits {
                no_clipboard: true,
                no_folders: false,
                idle_minutes: u32::MAX,
            }),
        ] {
            let (tag, payload) = frame(&e.encode());
            assert_eq!(Event::decode(tag, &payload).unwrap(), e);
        }
        for e in [consent(MAX_CONSENT + 2), consent(0)] {
            let (tag, payload) = frame(&e.encode());
            assert!(Event::decode(tag, &payload).is_err());
        }
    }

    #[test]
    fn connect_debug_never_shows_the_password() {
        let req = ConnectRequest {
            relayed: false,
            address_host: "h".into(),
            address_port: 1,
            server_name: "h".into(),
            width: 800,
            height: 600,
            scale: 100,
            policy: NlaPolicy::Prefer,
            pin: None,
            username: "u".into(),
            domain: String::new(),
            legacy_graphics: false,
            clipboard: ClipboardMode::Text,
            folders: Vec::new(),
            sound: SoundMode::On,
            keyboard_layout: crate::layout::US,
            gateway: None,
        };
        let text = format!("{:?}", Command::Connect(Box::new(req)));
        assert!(!text.contains("password"), "{text}");
        let pw = Command::Password {
            nonce: 42,
            secret: SecretText(Zeroizing::new("hunter2".into())),
            blank: false,
        };
        let text = format!("{pw:?}");
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("<redacted>"));
        // It round-trips intact on the wire.
        let bytes = pw.encode();
        let (tag, payload) = frame(&bytes);
        match Command::decode(tag, &payload).unwrap() {
            Command::Password {
                nonce,
                secret,
                blank,
            } => {
                assert_eq!((nonce, secret.0.as_str(), blank), (42, "hunter2", false))
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_failure_kind_has_its_own_code() {
        let all = [
            FailKind::Network,
            FailKind::NlaNotOffered,
            FailKind::StandardSecurityOnly,
            FailKind::Authentication,
            FailKind::Tls,
            FailKind::Protocol,
            FailKind::Engine,
            FailKind::GraphicsPipelineRequired,
            FailKind::UnsupportedSecurity,
            FailKind::GraphicsPipeline,
            FailKind::MemoryLimit,
            FailKind::RedirectRefused,
            FailKind::GatewayUnsupported,
            FailKind::GatewayDenied,
            FailKind::GatewayTarget,
            FailKind::GatewayIdle,
            FailKind::GatewayEnded,
        ];
        for k in all {
            assert_eq!(FailKind::from_code(k.code()), Some(k));
        }
        assert_eq!(FailKind::from_code(all.len() as u8), None);
        let phases = [
            FailPhase::Connect,
            FailPhase::X224,
            FailPhase::Tls,
            FailPhase::CredSsp,
            FailPhase::Capabilities,
            FailPhase::Gfx,
            FailPhase::Session,
            FailPhase::Engine,
            FailPhase::Redirection,
            FailPhase::Gateway,
        ];
        for p in phases {
            assert_eq!(FailPhase::from_code(p.code()), Some(p));
            assert!(!p.label().is_empty());
        }
        assert_eq!(FailPhase::from_code(phases.len() as u8), None);
    }

    #[test]
    fn events_round_trip() {
        let cert = CertInfo {
            subject: "CN=win".into(),
            issuer: "CN=win".into(),
            sans: vec!["win".into(), "192.0.2.1".into()],
            not_before: Some(1),
            not_after: None,
            sha256: [3; 32],
            error: "UnknownIssuer".into(),
        };
        let all = [
            Event::HelloAck { version: 1 },
            Event::Stage(Stage::Authenticating),
            Event::Connected {
                width: 1024,
                height: 768,
                nla: true,
            },
            Event::DesktopSize {
                width: 800,
                height: 600,
            },
            Event::FrameEnd,
            Event::CertUntrusted(Box::new(cert.clone())),
            Event::CertChanged {
                pinned: [1; 32],
                presented: Box::new(cert),
            },
            Event::Failed {
                kind: FailKind::NlaNotOffered,
                phase: FailPhase::X224,
                message: "no NLA".into(),
            },
            Event::Closed {
                reason: "bye".into(),
            },
            Event::OldCipher,
            Event::ResizeUnavailable,
            Event::MonitorsUnavailable,
            Event::NeedPassword {
                nonce: u64::MAX,
                nla: true,
            },
            Event::NeedPassword {
                nonce: 1,
                nla: false,
            },
            Event::Stage(Stage::Redirecting),
            Event::Redirected {
                width: 1920,
                height: 1080,
            },
            Event::Pointer(PointerShape::Arrow),
            Event::Pointer(PointerShape::ResizeNeSw),
            Event::Pointer(PointerShape::Hidden),
            Event::Sound(SoundState::Off),
            Event::Sound(SoundState::Ready),
            Event::Sound(SoundState::NoFormat),
            Event::Sound(SoundState::NoDevice),
            Event::Sound(SoundState::Stopped),
            Event::ClipboardReady,
            Event::RemoteText("line1\r\nline2 ✓".into()),
            Event::RemoteText(String::new()),
            Event::RemoteTextTooLarge,
            Event::NeedText { id: u32::MAX },
            Event::RemoteFiles {
                list: 1,
                files: vec![
                    RemoteFile {
                        index: 0,
                        name: "report.pdf".into(),
                        size: Some(5),
                        dir: false,
                        nested: false,
                    },
                    RemoteFile {
                        index: 7,
                        name: "logs".into(),
                        size: None,
                        dir: true,
                        nested: true,
                    },
                ],
            },
            Event::RemoteFilesRefused { count: 100_000 },
            Event::RemoteChunk { data: vec![9; 300] },
            Event::RemoteChunk { data: Vec::new() },
            Event::ChunkFailed,
            Event::NeedChunk {
                generation: 2,
                stream: 5,
                index: 0,
                offset: 1 << 40,
                len: 65536,
            },
            Event::ServeRefused {
                generation: 3,
                index: 1,
                why: ServeRefusal::NotOffered,
            },
            Event::ServeRefused {
                generation: 0,
                index: u32::MAX,
                why: ServeRefusal::OutOfRange,
            },
            Event::ServeRefused {
                generation: 1,
                index: 0,
                why: ServeRefusal::TooManyRequests,
            },
            Event::ServeRefused {
                generation: 1,
                index: 0,
                why: ServeRefusal::TimedOut,
            },
        ];
        for e in all {
            let bytes = e.encode();
            let (tag, payload) = frame(&bytes);
            assert_eq!(Event::decode(tag, &payload).unwrap(), e);
        }
    }

    #[test]
    fn an_unknown_refusal_is_malformed() {
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u32.to_le_bytes());
        payload.extend_from_slice(&0u32.to_le_bytes());
        for code in [0u8, 5, 255] {
            let mut p = payload.clone();
            p.push(code);
            assert!(Event::decode(tag::SERVE_REFUSED, &p).is_err(), "{code}");
        }
    }

    #[test]
    fn clipboard_text_is_bounded() {
        // A length above the cap is refused before anything is read.
        let mut p = ((MAX_CLIPBOARD_TEXT + 1) as u32).to_le_bytes().to_vec();
        p.extend(std::iter::repeat_n(b'a', 8));
        assert!(Event::decode(tag::REMOTE_TEXT, &p).is_err());
        let mut c = 1u32.to_le_bytes().to_vec();
        c.push(1);
        c.extend(&p);
        assert!(Command::decode(tag::CLIPBOARD_TEXT, &c).is_err());
        assert!(
            Command::decode(tag::CLIPBOARD_TEXT, &[1, 0, 0, 0, 2]).is_err(),
            "bad bool"
        );
        // Invalid UTF-8 and truncation are refused.
        assert!(Event::decode(tag::REMOTE_TEXT, &[2, 0, 0, 0, 0xC3, 0x28]).is_err());
        assert!(Event::decode(tag::REMOTE_TEXT, &[5, 0, 0, 0, b'a']).is_err());
        // Never cut: text over the cap doesn't decode at all, text at the cap arrives whole.
        let long = "é".repeat(MAX_CLIPBOARD_TEXT / 2 + 1);
        assert!(!clipboard_text_fits(&long));
        let bytes = Event::RemoteText(long).encode();
        let (tag, payload) = frame(&bytes);
        assert!(Event::decode(tag, &payload).is_err());
        let exact = "a".repeat(MAX_CLIPBOARD_TEXT);
        assert!(clipboard_text_fits(&exact));
        let bytes = Event::RemoteText(exact.clone()).encode();
        let (tag, payload) = frame(&bytes);
        assert_eq!(
            Event::decode(tag, &payload).unwrap(),
            Event::RemoteText(exact)
        );
    }

    #[test]
    fn file_messages_are_bounded() {
        // Chunk over the cap, zero-length fetch, empty or oversize file lists, empty or long names.
        let mut big = ((MAX_CHUNK + 1) as u32).to_le_bytes().to_vec();
        big.extend([0u8; 4]);
        assert!(Event::decode(tag::REMOTE_CHUNK, &big).is_err());
        let fetch = |len: u32| {
            let mut p = Vec::new();
            p.extend(1u32.to_le_bytes());
            p.extend(0u32.to_le_bytes());
            p.extend(0u64.to_le_bytes());
            p.extend(len.to_le_bytes());
            Command::decode(tag::FETCH_CHUNK, &p)
        };
        assert!(fetch(0).is_err());
        assert!(fetch(MAX_CHUNK as u32 + 1).is_err());
        assert!(fetch(4096).is_ok());
        let files = |n: u32| {
            let mut p = 1u32.to_le_bytes().to_vec();
            p.extend(n.to_le_bytes());
            Event::decode(tag::REMOTE_FILES, &p)
        };
        assert!(files(0).is_err());
        assert!(files(MAX_REMOTE_FILES as u32 + 1).is_err());
        let long = Command::OfferFiles {
            generation: 1,
            files: vec![LocalFile {
                name: "x".repeat(MAX_FILE_NAME + 1),
                size: 1,
                mtime: 0,
            }],
        };
        let bytes = long.encode();
        let (t, payload) = frame(&bytes);
        assert!(Command::decode(t, &payload).is_err());
        let empty_name = Event::RemoteFiles {
            list: 1,
            files: vec![RemoteFile {
                index: 0,
                name: String::new(),
                size: None,
                dir: false,
                nested: false,
            }],
        };
        let bytes = empty_name.encode();
        let (t, payload) = frame(&bytes);
        assert!(Event::decode(t, &payload).is_err());
    }

    #[test]
    fn hostile_messages_are_rejected() {
        // Unknown tag, truncation, trailing bytes, bad enum values, oversize length.
        assert!(Event::decode(0xFF, &[]).is_err());
        assert!(Event::decode(tag::CONNECTED, &[1, 0]).is_err());
        assert!(Event::decode(tag::FRAME_END, &[0]).is_err());
        assert!(Event::decode(tag::STAGE, &[9]).is_err());
        for bad in [&[5][..], &[255], &[], &[1, 0]] {
            assert!(Event::decode(tag::SOUND, bad).is_err(), "{bad:?}");
        }
        for bad in [&[2][..], &[], &[1, 0]] {
            assert!(Command::decode(tag::MUTE, bad).is_err(), "{bad:?}");
        }
        assert!(Event::decode(tag::FAILED, &[99, 0, 0, 0]).is_err());
        assert!(
            Event::decode(tag::FAILED, &[0, 99, 0, 0]).is_err(),
            "bad phase"
        );
        assert!(
            Event::decode(tag::NEED_PASSWORD, &[0; 8]).is_err(),
            "nla flag missing"
        );
        assert!(Event::decode(tag::NEED_PASSWORD, &[0, 0, 0, 0, 0, 0, 0, 0, 2]).is_err());
        assert!(Command::decode(tag::MOUSE_BUTTON, &[7, 1]).is_err());
        assert!(Command::decode(tag::UNICODE, &[0, 0xD8, 0, 0, 1]).is_err());
        let mut big = (MAX_MESSAGE as u32 + 1).to_le_bytes().to_vec();
        big.push(tag::FRAME_END);
        assert!(read_header(&mut &big[..]).is_err());
        let zero = [0u8, 0, 0, 0];
        assert!(read_header(&mut &zero[..]).is_err());
        // A string longer than its own prefix allows.
        let mut s = vec![tag::CLOSED];
        s.extend_from_slice(&(MAX_STRING as u16 + 1).to_le_bytes());
        assert!(Event::decode(tag::CLOSED, &s[1..]).is_err());
        // Clean EOF is not an error.
        assert!(read_header(&mut &[][..]).unwrap().is_none());
    }

    #[test]
    fn rects_are_written_with_stride_and_strips_fit() {
        let stride = 4 * 4;
        let rows: Vec<u8> = (0..(stride * 3) as u32).map(|v| v as u8).collect();
        let mut out = Vec::new();
        write_rect(&mut out, 1, 0, 2, 3, &rows[4..], stride).unwrap();
        let (tag, payload) = frame(&out);
        assert_eq!(tag, tag::RECT);
        assert_eq!(&payload[..8], &[1, 0, 0, 0, 2, 0, 3, 0]);
        assert_eq!(&payload[8..16], &rows[4..12]);
        assert_eq!(&payload[16..24], &rows[20..28]);
        for w in [1u16, 640, 1920, 8192] {
            let h = strip_rows(w);
            assert!(h >= 1);
            assert!(9 + usize::from(w) * 4 * usize::from(h) <= MAX_MESSAGE);
        }
    }
}
