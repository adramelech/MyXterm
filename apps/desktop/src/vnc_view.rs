//! A VNC session in a MyXterm tab (PROTO-004, ADR-0014 step 5, design review VNC-UI-R4). The RFB bytes are parsed
//! by the separate `myxterm-vnc-engine` process; this view only shows what `myxterm_vnc::Session` let through and
//! asks the user what `myxterm_vnc::policy` says to ask. The pane's drawing, capture and strip pieces are shared with
//! the RDP tab (`remote_view`).
//!
//! The order of a connection, as the user sees it: (PROD only: a start card that needs two presses) → connecting →
//! (no TLS on a direct route: the first-unencrypted card, unless this host and port were accepted before) →
//! (a certificate the system does not trust: the trust card; a changed pinned certificate: a hard stop) →
//! (a password card) → the desktop. PROD never connects without TLS and opens view-only. A failure is a card in
//! MyXterm's words, with what the server said under Details.
//!
//! Clipboard text (ADR-0014 point 16, Settings > Remote desktop > "Clipboard in VNC tabs"): the local clipboard goes
//! to the remote only on a paste chord in the captured tab or "Send clipboard text", as decided by
//! `myxterm_vnc::clipboard::may_send`, in UTF-8 when the server's clipboard caps take it (`clipboard::route`), else
//! in Latin-1; remote text reaches the local clipboard only right after the user worked in the tab (on a route with
//! an unencrypted leg: right after a copy chord), otherwise "Copy remote text" holds it. A server that only says it
//! holds text is asked for it under the same rule, or when the user clicks "Copy remote text"; never by itself.

use crate::remote_view::capture::{
    clipboard_chord, is_release_chord, mods, os_reserved, plain_tab,
};
use crate::remote_view::chrome::{self, strip_button};
use crate::remote_view::clipboard::{
    PROD_CONFIRM_WINDOW, RemoteCopy, is_copy, is_paste, remote_copy,
};
#[cfg(test)]
use crate::remote_view::tiles::tile_image;
use crate::remote_view::tiles::{self, Tile};
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace};
use gpui::{
    App, Bounds, ClickEvent, Context, ElementInputHandler, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, KeyDownEvent, KeyUpEvent, KeyboardButton, Keystroke,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    RenderImage, Role, ScrollDelta, ScrollEvent, Subscription, Task, Toggled, UTF16Selection,
    Window, canvas, div, prelude::*, px, size as gsize,
};
use myxterm_remote_display::fit::Fit;
use myxterm_remote_display::framebuffer::Rect;
use myxterm_remote_display::supervisor::Update;
use myxterm_sessions::{Entry, Kind, VNC_PORT};
use myxterm_tlstrust::{CertInfo, CertPin};
use myxterm_tunnels::SshVia;
use myxterm_tunnels::stdio::relay::{Limits, Outcome, RelayTunnel};
use myxterm_tunnels::stdio::{Lost, SshFailure, Unreachable};
use myxterm_vnc::clipboard::{self as clip, Act, Outgoing, RemoteClip, RemoteText, SendCheck};
use myxterm_vnc::input::{Keyboard, Mouse, button as mouse_button, is_text_key};
use myxterm_vnc::policy::{
    self, Button, Card, CardKind, CertTrust, Narrowed, Path, Question, Remember, SavedUse,
    SshReach, TunnelEnd, TunnelLost, TunnelNames,
};
use myxterm_vnc::proto::{
    Auth, ClipboardMode, CredentialKind, DEFAULT_MAX_PIXELS, Event, FailKind, MAX_PIXELS, MAX_SIDE,
    Request, Secret, Stage, Transport, security,
};
use myxterm_vnc::records::{Records, Word, password_scope, pin_scope, via_addr, via_host};
use myxterm_vnc::sequence::{Route, Sequence};
use myxterm_vnc::session::{Pipe, Session};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use crate::remote_view::capture::RELEASE_CHORD;

/// Settings > Remote desktop > "Clipboard in VNC tabs". Off: the connect request says so, the helper drops server
/// text and the tab sends none.
static CLIPBOARD_ALLOWED: AtomicBool = AtomicBool::new(true);

/// Applies the clipboard setting to VNC tabs connected from now on.
pub fn set_clipboard_allowed(on: bool) {
    CLIPBOARD_ALLOWED.store(on, Ordering::Relaxed);
}

/// The notice when the remote copied text and the clipboard is off (once per tab).
const CLIPBOARD_OFF_NOTICE: &str =
    "The remote copied text; the clipboard is off for VNC tabs (Settings > Remote desktop).";
/// How long "Copy remote text" waits for the remote's text after asking for it.
const PULL_WINDOW: Duration = Duration::from_secs(10);
const PULL_UNANSWERED: &str = "The remote didn't send its text.";
const REMOTE_TOO_LARGE: &str = "The remote copied more than 1 MB of text: it wasn't taken.";
const OFFER_LAPSED: &str =
    "The remote didn't ask for the clipboard text within 10 s, so it wasn't sent.";

/// How long the first press of a PROD confirmation stays armed.
const ARM: Duration = Duration::from_secs(5);
/// The slot in `VncView::stops` of the first-unencrypted card's tick (the buttons use the slots from 0).
const TICK: usize = 7;
/// The slot of a card's Details toggle (the last Tab stop when the card has a detail).
const DETAILS: usize = 8;
/// The password card's ticks: "Use the saved password", Remember (or Update), "May be sent unencrypted".
const USE_SAVED: usize = 9;
const REMEMBER: usize = 10;
const PLAIN: usize = 11;
/// Focusable items a strip menu has at most.
const MENU_ITEMS: usize = 5;
/// The bell plate shows this long, at most once per this interval (no animation: reduced motion is respected).
const BELL: Duration = Duration::from_millis(1500);
/// The line on a card whose restarted attempt asked a different question (review VNC-VIEW-R1 M2).
const ASKS_ELSE: &str = "The server now asks for something else.";

/// The per-host record of which identities used TLS, next to the pins. None in demo mode (nothing is written).
pub(crate) fn records_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join("vnc_security.txt"))
}

fn pins_path() -> Option<PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join("cert_pins.txt"))
}

/// What MyXterm remembers about a VNC identity's TLS, for the session editor (VNC-UI-R4 B2, M2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TlsKnown {
    /// The record says `tls`.
    pub tls: bool,
    /// The record says `plain-ok`.
    pub plain_ok: bool,
    /// A certificate is pinned.
    pub pinned: bool,
    /// The record or pin file can't be read (the tab connects to nothing; the editor says so).
    pub unreadable: bool,
}

impl TlsKnown {
    /// Something "Forget TLS record…" would remove.
    pub fn any(&self) -> bool {
        self.tls || self.plain_ok || self.pinned
    }
}

/// What is recorded for the identity `(via, host, port)`; `via` is the tunnel's SSH `host:port`
/// ([`myxterm_vnc::records::via_addr`]), `None` for a direct route (review VNC-TUNNEL-R1 B2).
pub(crate) fn tls_known(via: Option<&str>, host: &str, port: u16) -> TlsKnown {
    tls_known_in(
        records_path().as_deref(),
        pins_path().as_deref(),
        via,
        host,
        port,
    )
}

fn tls_known_in(
    records: Option<&std::path::Path>,
    pins: Option<&std::path::Path>,
    via: Option<&str>,
    host: &str,
    port: u16,
) -> TlsKnown {
    let mut k = TlsKnown::default();
    let Some(scope) = pin_scope(via) else {
        // A via that can't be keyed: nothing can be told about it, so nothing is assumed.
        k.unreadable = true;
        return k;
    };
    if let Some(p) = records {
        match Records::open(p).map(|r| r.lookup(via, host, port)) {
            Ok(Ok(w)) => {
                k.tls = w == Some(Word::Tls);
                k.plain_ok = w == Some(Word::PlainOk);
            }
            _ => k.unreadable = true,
        }
    }
    if let Some(p) = pins {
        match crate::rdp_view::pin_in_scope(p, &scope, host, port) {
            Ok(pin) => k.pinned = pin.is_some(),
            Err(_) => k.unreadable = true,
        }
    }
    k
}

/// "Forget TLS record…": removes the identity's record word (and its damaged lines) and its VNC pin, for exactly
/// this via; another tunnel to the same target keeps its own. Never for PROD (the editor doesn't offer it).
pub(crate) fn forget_tls(via: Option<&str>, host: &str, port: u16) -> Result<(), String> {
    forget_tls_in(
        records_path().as_deref(),
        pins_path().as_deref(),
        via,
        host,
        port,
    )
}

fn forget_tls_in(
    records: Option<&std::path::Path>,
    pins: Option<&std::path::Path>,
    via: Option<&str>,
    host: &str,
    port: u16,
) -> Result<(), String> {
    let scope = pin_scope(via).ok_or("the SSH tunnel's host can't be part of a record")?;
    if let Some(p) = records {
        Records::open(p)
            .and_then(|mut r| r.forget(via, host, port))
            .map_err(|e| format!("the TLS record couldn't be changed: {e}"))?;
    }
    if let Some(p) = pins {
        myxterm_tlstrust::pins::PinStore::open(p)
            .and_then(|mut s| s.remove(&scope, host, port))
            .map_err(|e| format!("the trusted certificate couldn't be removed: {e}"))?;
    }
    Ok(())
}

/// How much of the identity strip fits (VNC-UI-R4 M8): at `Full` everything; `Compact` drops the "VNC · built-in"
/// label and shortens the capture hint; at `Overflow` the buttons fold into "⋯" and the hint and the auth plate
/// go. The host elides in the middle when it still doesn't fit (never under 12 characters); plates never shrink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StripLevel {
    Full,
    Compact,
    Overflow,
}

/// The level for a strip `width` wide whose optional parts (the environment plate, an armed "Press again to
/// control") take `extra` more (review VNC-VIEW-R1 M6).
pub(crate) fn strip_level(width: f32, extra: f32) -> StripLevel {
    let width = width - extra;
    if width >= 820.0 {
        StripLevel::Full
    } else if width >= 560.0 {
        StripLevel::Compact
    } else {
        StripLevel::Overflow
    }
}

/// About how wide the environment plate and the armed Control label are, for [`strip_level`].
const ENV_PLATE_W: f32 = 60.0;
const ARMED_LABEL_W: f32 = 110.0;
/// "Copy remote text" while remote text is held.
const COPY_REMOTE_W: f32 = 120.0;
/// The host never elides below this many characters.
const HOST_MIN_CHARS: f32 = 12.0;

/// What the stage of a connection is called on the connecting card and in the strip.
fn stage_text(s: Stage) -> &'static str {
    match s {
        Stage::Connecting => "Connecting\u{2026}",
        Stage::Negotiating => "Agreeing on security\u{2026}",
        Stage::Tls => "Starting TLS\u{2026}",
        Stage::Authenticating => "Signing in\u{2026}",
        Stage::Initializing => "Opening the desktop\u{2026}",
    }
}

/// The helper's exit as a card body (the title already names the engine): "It stopped unexpectedly (<status>)."
fn engine_stopped_text(why: Option<&str>) -> String {
    let status = why
        .map(|w| {
            let w = w
                .strip_prefix("the VNC engine stopped:")
                .or_else(|| w.strip_prefix("the VNC engine exited unexpectedly"))
                .unwrap_or(w)
                .trim();
            w.strip_prefix('(')
                .and_then(|x| x.strip_suffix(')'))
                .unwrap_or(w)
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());
    match status {
        Some(s) => format!("It stopped unexpectedly ({s})."),
        None => "It stopped unexpectedly.".into(),
    }
}

/// The buttons a card shows on this tab: never a way around the policy for PROD (review VNC-VIEW-R1 M1), also for
/// a card that was built before the tab became PROD.
fn card_buttons(prod: bool, card: &Card) -> Vec<Button> {
    let shown: Vec<Button> = card
        .buttons
        .iter()
        .copied()
        .filter(|b| !(prod && matches!(b, Button::SystemClient | Button::ConnectWithoutTls)))
        .collect();
    if shown.is_empty() {
        vec![Button::Close]
    } else {
        shown
    }
}

/// The first 4 bytes of a fingerprint in hex, for the password card's transport line.
fn short_fingerprint(sha: &[u8; 32]) -> String {
    sha[..4].iter().map(|b| format!("{b:02X}")).collect()
}

#[derive(Clone, Debug)]
enum Phase {
    /// Not dialled yet. A non-PROD tab dials when it is first shown; PROD waits for the start card.
    Start,
    Connecting(Stage),
    /// No TLS on a direct route and no `plain-ok` record: nothing is sent until the user answers.
    Unencrypted,
    Password(CredentialKind),
    Trust(Box<CertInfo>),
    Changed {
        pinned: [u8; 32],
        presented: Box<CertInfo>,
    },
    Connected,
    Ended {
        card: Card,
        /// Text from the server (a failure reason), shown only under Details.
        detail: Option<String>,
    },
}

/// How an attempt starts.
enum Attempt {
    /// Connect, Reconnect, the first show: the request from the policy. `arm`: the start card's press, which on
    /// PROD only arms the first time.
    New { arm: bool },
    /// A card answered after the server stopped waiting: this attempt's request again, its answers given once.
    Again,
    /// "Trust once" or "Always trust for this host and port": the request `Sequence::retry_trusting` built.
    Trusting(Request),
    /// "Connect without TLS…": the request `Sequence::retry_without_tls` built. It never writes a record.
    WithoutTls(Request),
}

/// What the shown card says about the server. Kept in the view, so a card the helper ended under keeps its facts
/// (review VNC-VIEW-R1 M2).
#[derive(Clone, Copy, Debug, Default)]
struct Facts {
    minor: u8,
    chosen: Option<u8>,
    unencrypted: bool,
    auth: Option<Auth>,
    /// The attempt's request pinned a certificate.
    pinned: bool,
}

/// Tests: makes a fake helper for a request (`None`: as if the engine were not installed).
#[cfg(test)]
pub(crate) type FakeDial = Rc<dyn Fn(&Request) -> Option<Box<dyn Pipe>>>;

/// Starts the helper for a request: the VNC engine next to the app, or (tests) a fake pipe.
enum Dial {
    Engine,
    #[cfg(test)]
    Fake(FakeDial),
}

/// Which strip menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    Keys,
    More,
}

/// What a PROD confirmation's first press armed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Armed {
    Connect,
    Control,
    CtrlAltDel,
}

pub enum VncEvent {
    /// Open the session in the system VNC app.
    OpenInSystemClient(Box<Entry>),
    /// Open the session editor.
    EditSession(String),
    /// Open this saved SSH session in a terminal tab (the tunnel's via, to check and save its host key).
    OpenSshSession(String),
    /// Close this tab (through the workspace's close, which asks for a live session).
    Close,
    /// "Remember this password" stored the credential in the OS keychain after a successful sign-in: the workspace
    /// assigns it to the saved session (one write of the sessions file, which never holds a secret).
    AssignCredential { session: String, credential: String },
    /// "Forget saved password": the workspace removes the credential when no other session uses it, otherwise only
    /// unassigns it from this session, then tells the view ([`VncView::forgot`]).
    ForgetSavedPassword {
        session: String,
        credential: String,
        label: String,
    },
}

pub struct VncView {
    /// The saved session as it is now (the editor's changes arrive through [`Self::set_entry`]).
    entry: Entry,
    /// The identity of the current attempt; a new attempt takes it from `entry` again.
    host: String,
    port: u16,
    /// The tunnel's SSH session as `host:port` (review VNC-TUNNEL-R1 B2), part of the identity for the pin, the
    /// record and the cards; `None` on a direct route. Read at a new attempt and kept for retries like `host`.
    via: Option<String>,
    /// How this attempt reaches the server (review VNC-TUNNEL-R1 B1), from `via` and `host`.
    path: policy::Path,
    /// The saved SSH session the entry tunnels through, as the workspace has it now (its environment counts:
    /// review VNC-TUNNEL-R1 M8).
    via_entry: Option<Entry>,
    /// This attempt's SSH carrier (checked after the PROD arm) and the names its cards use; `None` on a direct
    /// route. Kept for retries like `via`.
    carrier: Option<SshVia>,
    names: Option<TunnelNames>,
    /// This attempt's `ssh -W` (review VNC-TUNNEL-R1 M4): one per attempt, never reused.
    tunnel: Option<RelayTunnel>,
    /// Earlier attempts' ssh, still ending: a new ssh starts only once they are gone (M4).
    closing: Vec<std::thread::JoinHandle<()>>,
    /// A tunnelled attempt waiting for `closing`; `launches` changes when it is cancelled.
    pending: Option<(Request, Sequence)>,
    launches: u64,
    /// The shown card's Details came from ssh (labelled as such), not from the VNC server.
    detail_from_ssh: bool,
    prod: bool,
    focus: FocusHandle,
    phase: Phase,
    session: Option<Session<Box<dyn Pipe>>>,
    dial: Dial,
    records_file: Option<PathBuf>,
    pins_file: Option<PathBuf>,
    /// Why this attempt's allowed set is narrowed, for the cards.
    narrowed: Narrowed,
    /// The record for this identity when the attempt started.
    record: Option<Word>,
    /// The first-unencrypted card's "don't show this again" tick.
    plain_ok: bool,
    /// This attempt came from "Connect without TLS…": no record is written and the card has no tick (review
    /// VNC-VIEW-R1 M3). Cleared by a new attempt.
    no_record: bool,
    /// The certificate this connection verified (TLS only).
    verified: Option<[u8; 32]>,
    /// The next attempt with the larger desktop limit ("Reconnect once with the larger limit").
    larger_once: bool,
    /// The request "Trust" or "Connect without TLS…" starts, prepared when the card came.
    retry: Option<Request>,
    /// The current attempt's request (a restart after the server stopped waiting sends it again).
    request: Option<Request>,
    /// The card's answer restarts the connection at the next frame (it needs the window).
    pending_restart: bool,
    /// A card outlived the server's wait (VNC-UI-R4 M5): the question it asked. The answer starts a new attempt,
    /// which is answered by itself once if it asks exactly the same.
    stopped_waiting: Option<Question>,
    /// The answers the restarted attempt gives by itself, each once (review VNC-VIEW-R1 M2).
    answer_go: Option<Question>,
    answer_password: Option<Question>,
    /// The first-unencrypted question this attempt answered (carried into a restart from the password card).
    answered_go: Option<Question>,
    /// This attempt is a restart after the server stopped waiting: another stop ends with the normal card.
    restarted: bool,
    /// The question the shown card asks.
    asking: Option<Question>,
    facts: Facts,
    user: gpui::Entity<TextInput>,
    password: gpui::Entity<SecureInput>,
    card_error: Option<String>,
    /// A neutral line on the card ([`ASKS_ELSE`]).
    card_note: Option<&'static str>,
    /// Focus the card's default stop at the next frame.
    focus_card: bool,
    /// The card buttons' focus handles, in order (Tab cycles them), then the tick and the Details toggle.
    stops: Vec<FocusHandle>,
    /// How many of `stops` the shown card's buttons use.
    stop_count: Cell<usize>,
    details_open: bool,
    keyboard: Keyboard,
    mouse: Mouse,
    captured: bool,
    /// PROD opens view-only; turning it off there is a confirmed step. Every tab can turn it on.
    view_only: bool,
    armed: Option<(Armed, Instant)>,
    menu: Option<Menu>,
    /// The menu items' focus handles; the first is focused when a menu opens.
    menu_stops: Vec<FocusHandle>,
    focus_menu: bool,
    /// Where "Send keys" and "⋯" were drawn, for their menus.
    keys_anchor: Rc<Cell<Bounds<Pixels>>>,
    more_anchor: Rc<Cell<Bounds<Pixels>>>,
    visible: bool,
    shown_once: bool,
    remote: (u16, u16),
    tiles: Vec<Tile>,
    retired: Vec<Arc<RenderImage>>,
    generation: u64,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// An input-method composition in progress.
    marked: Option<String>,
    notice: Option<(String, bool)>,
    /// "The remote copied text; the clipboard is off…" was shown in this tab.
    cut_text_noted: bool,
    /// The fingerprint of the text this tab last put on the OS clipboard from the remote: pasting it back sends only
    /// the key (the remote has it).
    remote_echo: Option<u64>,
    /// The fingerprint of the text this connection last sent; it is not sent again until the remote copies.
    last_sent: Option<u64>,
    /// When input last went to the remote from this tab, and when a copy chord did.
    last_input: Option<Instant>,
    copy_chord: Option<Instant>,
    /// Remote text not put on the clipboard by itself ("Copy remote text"): the latest only, wiped on end and close.
    remote_held: Option<RemoteText>,
    /// The remote said it holds text that was not asked for ("Copy remote text" asks): nothing of it is here.
    remote_available: bool,
    /// When "Copy remote text" asked the remote for its text: the answer is written within [`PULL_WINDOW`].
    pull: Option<Instant>,
    /// A multi-line paste into a PROD host waiting for its second press: (text fingerprint, asked at).
    prod_paste: Option<(u64, Instant)>,
    /// The "goes unencrypted" notice was shown for this connection.
    plain_noted: bool,
    bell: Option<Instant>,
    wake: futures::channel::mpsc::UnboundedSender<()>,
    drain: futures::channel::mpsc::UnboundedSender<()>,
    _wake_task: Task<()>,
    _drain_task: Task<()>,
    _subs: Vec<Subscription>,
    /// The session is in the sessions file: only then is a password remembered for it.
    saved: bool,
    /// The saved session's credential (id, label), when the index has it. No secret is read for it.
    credential: Option<(String, String)>,
    /// Where saved passwords are read and written.
    keys: Keys,
    /// Counts attempts: a keychain read, a held password and an automatic answer belong to the attempt they were
    /// made for.
    attempt: u64,
    /// The nonce of this attempt's password question.
    password_nonce: Option<u64>,
    /// This question's "Remember this password" ([`policy::remember`]) and the card's ticks.
    remember_offer: Remember,
    remember: bool,
    remember_plain: bool,
    /// What this question does with the saved password ([`policy::saved_use`]), and the card's ticks.
    saved_use: SavedUse,
    use_saved: bool,
    update_saved: bool,
    /// A line on the card about the saved password (another address, the vault refused).
    saved_note: Option<String>,
    /// The attempt that sent the saved password by itself, and the one that sent it at all.
    auto_sent: Option<u64>,
    sent_saved: Option<u64>,
    /// The typed password held for Remember or Update until its attempt's outcome (wiped on drop).
    held: Option<(u64, Hold)>,
    /// A keychain read for this attempt's question (a write outlives the attempt and the tab: detached).
    vault_task: Option<Task<()>>,
    #[cfg(test)]
    pub(crate) sent_for_test: Vec<String>,
    #[cfg(test)]
    ssh_for_test: Option<(PathBuf, Limits)>,
    #[cfg(test)]
    portable_for_test: Option<bool>,
    /// Tests: the clipboard setting for this tab (the global one is shared by tests running at once).
    #[cfg(test)]
    clipboard_for_test: Option<bool>,
    /// Tests: the relays the fake helpers speak through (the test stands in for the helper on the wire).
    #[cfg(test)]
    pub(crate) relays_for_test: Rc<std::cell::RefCell<Vec<myxterm_remote_display::relay::Relay>>>,
}

impl EventEmitter<VncEvent> for VncView {}

/// Closing the tab: the helper is asked to disconnect first (it releases held keys), then ssh gets the clean end on
/// its own thread (review VNC-TUNNEL-R1 M6), so the key releases reach the server as on a direct route.
impl Drop for VncView {
    fn drop(&mut self) {
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.close_tunnel();
    }
}

impl Focusable for VncView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl VncView {
    /// `via`: the saved session `entry` tunnels through (the workspace looks it up), if any.
    /// `saved`: the session is in the sessions file (only then can a password be remembered for it).
    pub fn new(
        entry: &Entry,
        via: Option<&Entry>,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        let mut v = Self::with(entry, Dial::Engine, records_path(), pins_path(), window, cx);
        v.saved = saved;
        v.refresh_credential();
        v.via_entry = via.cloned();
        v.prod = v.prod || v.via_prod();
        v.view_only = v.prod;
        v
    }

    /// Tests: a view whose helpers are fake pipes from `dial` (`None`: no engine), with its records and pins in
    /// the given files.
    #[cfg(test)]
    pub(crate) fn new_for_test(
        entry: &Entry,
        dial: FakeDial,
        records: PathBuf,
        pins: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        Self::with(
            entry,
            Dial::Fake(dial),
            Some(records),
            Some(pins),
            window,
            cx,
        )
    }

    fn with(
        entry: &Entry,
        dial: Dial,
        records_file: Option<PathBuf>,
        pins_file: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        let host = entry.host.trim().to_string();
        let port = entry.port.unwrap_or(VNC_PORT);
        let prod = entry
            .environment
            .as_deref()
            .is_some_and(myxterm_sessions::is_prod_env);
        let user =
            cx.new(|cx| TextInput::new("User name", entry.user.as_deref().unwrap_or_default(), cx));
        let password = cx.new(|cx| SecureInput::new("Password", cx));
        let focus = cx.focus_handle();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<()>();
        let wake_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while rx.next().await.is_some() {
                if this.update(cx, |v, cx| v.pump(cx)).is_err() {
                    break;
                }
            }
        });
        let (drain_tx, mut drain_rx) = futures::channel::mpsc::unbounded::<()>();
        let drain_task = cx.spawn(async move |this, cx| {
            use futures::StreamExt;
            while drain_rx.next().await.is_some() {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(4))
                        .await;
                    match this.update(cx, |v, _| v.flush()) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => return,
                    }
                }
                while drain_rx.try_recv().is_ok() {}
            }
        });
        let weak = cx.weak_entity();
        let intercept = cx.intercept_keystrokes(move |ev, window, cx| {
            let took = weak
                .update(cx, |v, cx| v.intercept(&ev.keystroke, window, cx))
                .unwrap_or(false);
            if took {
                cx.stop_propagation();
            }
        });
        let blur = cx.on_blur(&focus, window, |this, _, cx| this.release_keyboard(cx));
        // The 8-byte note follows what is typed.
        let typed = cx.observe(&password, |_, _, cx| cx.notify());
        VncView {
            entry: entry.clone(),
            host,
            port,
            via: None,
            path: policy::Path::Direct,
            via_entry: None,
            carrier: None,
            names: None,
            tunnel: None,
            closing: Vec::new(),
            pending: None,
            launches: 0,
            detail_from_ssh: false,
            prod,
            focus,
            phase: Phase::Start,
            session: None,
            dial,
            records_file,
            pins_file,
            narrowed: Narrowed::default(),
            record: None,
            plain_ok: false,
            no_record: false,
            verified: None,
            larger_once: false,
            retry: None,
            request: None,
            pending_restart: false,
            stopped_waiting: None,
            answer_go: None,
            answer_password: None,
            answered_go: None,
            restarted: false,
            asking: None,
            facts: Facts::default(),
            user,
            password,
            card_error: None,
            card_note: None,
            focus_card: true,
            stops: (0..12).map(|_| cx.focus_handle()).collect(),
            stop_count: Cell::new(0),
            details_open: false,
            keyboard: Keyboard::new(),
            mouse: Mouse::new(),
            captured: false,
            view_only: prod,
            armed: None,
            menu: None,
            menu_stops: (0..MENU_ITEMS).map(|_| cx.focus_handle()).collect(),
            focus_menu: false,
            keys_anchor: Rc::new(Cell::new(Bounds::default())),
            more_anchor: Rc::new(Cell::new(Bounds::default())),
            visible: false,
            shown_once: false,
            remote: (0, 0),
            tiles: Vec::new(),
            retired: Vec::new(),
            generation: 0,
            bounds: Rc::new(Cell::new(Bounds::default())),
            marked: None,
            notice: None,
            cut_text_noted: false,
            remote_echo: None,
            last_sent: None,
            last_input: None,
            copy_chord: None,
            remote_held: None,
            remote_available: false,
            pull: None,
            prod_paste: None,
            plain_noted: false,
            bell: None,
            wake: tx,
            drain: drain_tx,
            _wake_task: wake_task,
            _drain_task: drain_task,
            _subs: vec![intercept, blur, typed],
            saved: false,
            credential: None,
            keys: Keys::App,
            attempt: 0,
            password_nonce: None,
            remember_offer: Remember::NoPassword,
            remember: myxterm_vault::remember::DEFAULT_TICKED,
            remember_plain: false,
            saved_use: SavedUse::None,
            use_saved: false,
            update_saved: false,
            saved_note: None,
            auto_sent: None,
            sent_saved: None,
            held: None,
            vault_task: None,
            #[cfg(test)]
            sent_for_test: Vec::new(),
            #[cfg(test)]
            ssh_for_test: None,
            #[cfg(test)]
            portable_for_test: None,
            #[cfg(test)]
            clipboard_for_test: None,
            #[cfg(test)]
            relays_for_test: Rc::default(),
        }
    }

    pub fn title(&self) -> String {
        self.entry.name.clone()
    }

    /// The tab's environment: the entry's, or the tunnel session's when only that one is PROD (review
    /// VNC-TUNNEL-R1 M8).
    pub fn environment(&self) -> Option<String> {
        if !myxterm_sessions::is_prod_tag(self.entry.environment.as_deref()) && self.via_prod() {
            return self.via_entry.as_ref().and_then(|v| v.environment.clone());
        }
        self.entry.environment.clone()
    }

    /// The saved session the entry tunnels through, when it still exists.
    fn via_now(&self) -> Option<&Entry> {
        let id = self.entry.desktop.tunnel_via.as_deref()?;
        self.via_entry.as_ref().filter(|v| v.id == id)
    }

    /// The tunnel session is PROD (the tab then is: review VNC-TUNNEL-R1 M8).
    fn via_prod(&self) -> bool {
        self.via_now()
            .is_some_and(|v| myxterm_sessions::is_prod_tag(v.environment.as_deref()))
    }

    /// The names a PROD refusal on a tunnel uses: only where the last part is not encrypted (B1).
    fn tunnel_context(&self) -> Option<TunnelNames> {
        matches!(self.path, Path::TunnelSameHost | Path::TunnelOnward)
            .then(|| self.names.clone())
            .flatten()
    }

    pub fn is_prod(&self) -> bool {
        self.prod
    }

    fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// What the close confirmation names.
    pub fn close_label(&self) -> String {
        match &self.via {
            Some(v) => format!("{} through {v} (VNC)", self.address()),
            None => format!("{} (VNC)", self.address()),
        }
    }

    /// Whether a helper runs for this tab (every state that holds one: closing asks first).
    pub fn is_live(&self) -> bool {
        self.session.is_some() && !matches!(self.phase, Phase::Start | Phase::Ended { .. })
    }

    /// The saved session was edited (review VNC-VIEW-R1 minor 8). The next attempt (Reconnect) uses its host, port
    /// and Require TLS; a live connection keeps the identity it dialled. The environment applies at once.
    pub fn set_entry(&mut self, entry: &Entry, via: Option<&Entry>, cx: &mut Context<Self>) {
        let environment = entry.environment.clone();
        self.entry = Entry {
            environment: self.entry.environment.clone(),
            ..entry.clone()
        };
        self.via_entry = via.cloned();
        self.refresh_credential();
        self.set_environment(environment, cx);
        cx.notify();
    }

    /// The session's environment changed in the editor. Becoming PROD on a live connection without TLS, or under a
    /// card that would connect without it, ends it with the policy card (VNC-UI-R4 M1); PROD also turns view-only
    /// on.
    pub fn set_environment(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        let prod = myxterm_sessions::is_prod_tag(environment.as_deref()) || self.via_prod();
        if self.prod == prod && self.entry.environment == environment {
            return;
        }
        self.entry.environment = environment;
        if self.prod != prod {
            self.armed = None;
            self.prod = prod;
            if prod {
                self.view_only = true;
                self.release_keyboard(cx);
                let waiting = self.stopped_waiting.is_some();
                let plain = match &self.session {
                    Some(s) => s.sequence().unencrypted(),
                    None => waiting && self.facts.unencrypted,
                };
                if (self.is_live() || waiting) && plain && policy::prod_needs_tls(prod, self.path) {
                    let card = if matches!(self.phase, Phase::Connected) {
                        Card {
                            body: format!(
                                "This session is now marked PROD, and PROD never connects without encryption. \
                                 This connection has no TLS, so MyXterm ended it. {}",
                                policy::PROD_WAY_OUT
                            ),
                            ..policy::prod_unencrypted_card()
                        }
                    } else {
                        policy::prod_unencrypted_card_for(self.tunnel_context().as_ref())
                    };
                    self.end(card, None, cx);
                }
            }
        }
        cx.notify();
    }

    /// The tab was shown or hidden. Hidden tabs draw nothing and tell the server to stop sending; the first show of
    /// a non-PROD tab dials.
    pub fn set_visible(&mut self, v: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible == v {
            return;
        }
        self.visible = v;
        if v && !self.shown_once {
            self.shown_once = true;
            if !self.prod && matches!(self.phase, Phase::Start) {
                self.connect(window, cx);
            }
        }
        if !v {
            self.release_keyboard(cx);
            self.menu = None;
            for t in self.tiles.drain(..) {
                let _ = window.drop_image(t.image);
            }
            for img in self.retired.drain(..) {
                let _ = window.drop_image(img);
            }
        }
        if let Some(s) = &mut self.session
            && s.sequence().connected()
        {
            s.visible(v);
            if v {
                s.with_framebuffer(|fb| fb.damage_all());
            }
            let _ = self.drain.unbounded_send(());
        }
        cx.notify();
    }

    /// Waiting for the picture after the tab was shown again (input is off until it comes).
    fn refreshing(&self) -> bool {
        matches!(self.phase, Phase::Connected)
            && self.visible
            && self.session.as_ref().is_some_and(|s| {
                let q = s.sequence();
                q.connected() && !q.input_allowed()
            })
    }

    /// Ends the attempt with `card`. The typed password is wiped and no answer is carried any further.
    fn end(&mut self, card: Card, detail: Option<String>, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.close_tunnel();
        self.detail_from_ssh = false;
        self.captured = false;
        self.marked = None;
        self.keyboard.release_all();
        self.mouse.release_all();
        self.menu = None;
        self.armed = None;
        self.details_open = false;
        self.stopped_waiting = None;
        self.answer_go = None;
        self.answer_password = None;
        self.answered_go = None;
        self.restarted = false;
        self.pending_restart = false;
        self.card_note = None;
        self.password.update(cx, |p, cx| p.clear(cx));
        // A password held for Remember is wiped: only this attempt's success stores it.
        self.held = None;
        self.vault_task = None;
        self.clipboard_reset();
        self.phase = Phase::Ended { card, detail };
        self.focus_card = true;
    }

    /// A connection's clipboard state starts and ends empty: held remote text is wiped (zeroized on drop).
    fn clipboard_reset(&mut self) {
        self.remote_held = None;
        self.remote_available = false;
        self.pull = None;
        self.last_sent = None;
        self.last_input = None;
        self.copy_chord = None;
        self.prod_paste = None;
        self.plain_noted = false;
        self.remote_echo = None;
    }

    /// Whether new connections carry clipboard text (the setting, read when an attempt starts).
    fn clipboard_setting(&self) -> ClipboardMode {
        #[cfg(test)]
        if let Some(on) = self.clipboard_for_test {
            return if on {
                ClipboardMode::Text
            } else {
                ClipboardMode::Off
            };
        }
        if CLIPBOARD_ALLOWED.load(Ordering::Relaxed) {
            ClipboardMode::Text
        } else {
            ClipboardMode::Off
        }
    }

    /// The connected session's clipboard mode (Off while not connected).
    fn clipboard_mode(&self) -> ClipboardMode {
        match &self.session {
            Some(s) if s.sequence().connected() => s.sequence().clipboard(),
            _ => ClipboardMode::Off,
        }
    }

    /// The connection has a leg without encryption: no TLS, and not a tunnel to the VNC server's own loopback.
    fn plain_leg(&self) -> bool {
        let tls = self
            .session
            .as_ref()
            .and_then(|s| s.sequence().auth())
            .is_some_and(Auth::is_tls);
        !tls && self.path != Path::TunnelLoopback
    }

    /// Dials (Reconnect on a non-PROD tab, the first show).
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(Attempt::New { arm: false }, window, cx);
    }

    /// Reconnect (and once with the larger limit): PROD goes back to its start card, which needs two presses
    /// (review VNC-VIEW-R1 M1); others dial.
    fn reconnect(&mut self, larger: bool, window: &mut Window, cx: &mut Context<Self>) {
        if larger {
            self.larger_once = true;
        }
        if self.prod {
            self.phase = Phase::Start;
            self.armed = None;
            self.focus_card = true;
            cx.notify();
        } else {
            self.connect(window, cx);
        }
    }

    /// The pin scope of this identity (direct or through the via). A via that can't be keyed connects to nothing.
    fn scope(&self) -> Result<String, String> {
        pin_scope(self.via.as_deref()).ok_or_else(|| {
            "The SSH tunnel's host can't be part of a trusted-certificate record, so nothing was sent. Edit the \
             SSH session."
                .to_string()
        })
    }

    /// Reads this identity's pin. An unreadable file connects to nothing.
    fn read_pin(&self) -> Result<Option<[u8; 32]>, String> {
        let scope = self.scope()?;
        match &self.pins_file {
            None => Ok(None),
            Some(p) => crate::rdp_view::pin_in_scope(p, &scope, &self.host, self.port),
        }
    }

    /// Reads this identity's record (VNC-UI-R4 M2). An unreadable file connects to nothing.
    fn read_record(&self) -> Result<Option<Word>, String> {
        let Some(p) = &self.records_file else {
            return Ok(None);
        };
        Records::open(p)
            .map_err(|e| e.to_string())
            .and_then(|r| {
                r.lookup(self.via.as_deref(), &self.host, self.port)
                    .map_err(|d| d.to_string())
            })
            .map_err(|e| {
                format!(
                    "MyXterm can't read which VNC hosts used TLS before ({}): {e}. Without it MyXterm can't tell \
                     whether {} may connect without TLS, so nothing was sent. Repair the file, or remove it to \
                     start over: MyXterm then forgets which hosts used TLS, so every VNC host may connect without \
                     TLS again until it uses TLS once more.",
                    p.display(),
                    self.address()
                )
            })
    }

    /// Starts the helper for `request`.
    fn spawn(&self, request: &Request) -> Result<Box<dyn Pipe>, Card> {
        let missing = engine_missing_card;
        match &self.dial {
            Dial::Engine => {
                let engine = myxterm_vnc::engine_path().ok_or_else(missing)?;
                let wake = self.wake.clone();
                myxterm_vnc::Client::spawn(
                    &engine,
                    request.clone(),
                    Box::new(move || {
                        let _ = wake.unbounded_send(());
                    }),
                )
                .map(|cl| Box::new(cl) as Box<dyn Pipe>)
                .map_err(|e| {
                    ended_card(
                        "VNC engine error",
                        format!("Couldn't start the VNC engine: {e}"),
                        &[Button::Reconnect, Button::Close],
                    )
                })
            }
            #[cfg(test)]
            Dial::Fake(f) => f(request).ok_or_else(missing),
        }
    }

    /// Starts the helper for a relayed `request` and the relay it speaks through (tests: a fake pipe and a relay
    /// nothing reads).
    fn spawn_relayed(
        &self,
        request: &Request,
    ) -> Result<(Box<dyn Pipe>, myxterm_remote_display::relay::Relay), Card> {
        match &self.dial {
            Dial::Engine => {
                let engine = myxterm_vnc::engine_path().ok_or_else(engine_missing_card)?;
                let wake = self.wake.clone();
                myxterm_vnc::Client::spawn_relayed(
                    &engine,
                    request.clone(),
                    Box::new(move || {
                        let _ = wake.unbounded_send(());
                    }),
                )
                .map(|(cl, relay)| (Box::new(cl) as Box<dyn Pipe>, relay))
                .map_err(|e| {
                    ended_card(
                        "VNC engine error",
                        format!("Couldn't start the VNC engine: {e}"),
                        &[Button::Reconnect, Button::Close],
                    )
                })
            }
            #[cfg(test)]
            Dial::Fake(f) => f(request)
                .map(|p| {
                    let relay = myxterm_remote_display::relay::Relay::new(myxterm_vnc::proto::WIRE);
                    self.relays_for_test.borrow_mut().push(relay.clone());
                    (p, relay)
                })
                .ok_or_else(engine_missing_card),
        }
    }

    /// The system OpenSSH client (tests: their fake, never the real one).
    fn ssh_program(&self) -> Option<PathBuf> {
        #[cfg(test)]
        if let Dial::Fake(_) = self.dial {
            return self.ssh_for_test.as_ref().map(|(p, _)| p.clone());
        }
        myxterm_tunnels::stdio::stdio_program()
    }

    fn limits(&self) -> Limits {
        #[cfg(test)]
        if let Some((_, l)) = &self.ssh_for_test {
            return *l;
        }
        Limits::DEFAULT
    }

    /// Tests: the fake ssh and the tunnel's timing.
    #[cfg(all(test, unix))]
    pub(crate) fn set_ssh_for_test(&mut self, program: PathBuf, limits: Limits) {
        self.ssh_for_test = Some((program, limits));
    }

    /// Tests: whether this install counts as portable.
    #[cfg(all(test, unix))]
    pub(crate) fn set_portable_for_test(&mut self, portable: bool) {
        self.portable_for_test = Some(portable);
    }

    /// This install keeps its data next to the app (tests: their own answer).
    fn portable(&self) -> bool {
        #[cfg(test)]
        if let Some(p) = self.portable_for_test {
            return p;
        }
        myxterm_paths::is_portable()
    }

    /// Whether the tunnel session may carry this tab's tunnel (reviews VNC-TUNNEL-R1 M9, VNC-TUNNEL-R2 S4).
    fn check_via(&self) -> Result<SshVia, TunnelEnd> {
        let v = self.via_now().ok_or(TunnelEnd::ViaMissing)?;
        if v.kind != Kind::Ssh {
            return Err(TunnelEnd::ViaNotSsh);
        }
        // ssh would connect around the proxy.
        if v.ssh.proxy.is_some() || !v.ssh.proxy_command.is_empty() {
            return Err(TunnelEnd::ViaProxied);
        }
        let jump = v.jump.as_deref().is_some_and(|j| !j.trim().is_empty());
        if let Some(w) = policy::jump_refused(cfg!(windows), self.portable(), jump) {
            return Err(TunnelEnd::ViaJump(w));
        }
        Ok(SshVia::from_entry(v))
    }

    /// Spawns ssh, then the helper speaking through it, then the relay between them (review VNC-TUNNEL-R1 M4).
    fn open_tunnel(&self, request: &Request) -> Result<(Box<dyn Pipe>, RelayTunnel), Card> {
        let names = self.names.clone().unwrap_or_default();
        let carrier = self
            .carrier
            .as_ref()
            .ok_or_else(|| policy::tunnel_card(TunnelEnd::ViaMissing, &names))?;
        // A missing engine opens no SSH connection.
        if matches!(self.dial, Dial::Engine) && myxterm_vnc::engine_path().is_none() {
            return Err(engine_missing_card());
        }
        let program = self
            .ssh_program()
            .ok_or_else(|| policy::tunnel_card(TunnelEnd::SshMissing, &names))?;
        let cant = |m: String| {
            ended_card(
                "Can't connect",
                format!("{m}. Edit the session."),
                &[Button::EditSession, Button::Close],
            )
        };
        let known =
            myxterm_tunnels::stdio::known_hosts_option().map_err(|e| cant(e.to_string()))?;
        let args =
            myxterm_tunnels::stdio::stdio_args(carrier, &self.host, self.port, known.as_deref())
                .map_err(|e| cant(e.to_string()))?;
        let child = myxterm_tunnels::stdio::spawn_stdio(&program, &args).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                policy::tunnel_card(TunnelEnd::SshMissing, &names)
            } else {
                ended_card(
                    "SSH tunnel failed",
                    format!("Couldn't start ssh: {e}"),
                    &[Button::Reconnect, Button::Close],
                )
            }
        })?;
        let (pipe, relay) = match self.spawn_relayed(request) {
            Ok(p) => p,
            Err(card) => {
                // Its guard waits for the kill: never on the UI thread.
                std::thread::spawn(move || drop(child));
                return Err(card);
            }
        };
        let wake = self.wake.clone();
        let tunnel = RelayTunnel::start(
            child,
            relay,
            self.limits(),
            Box::new(move || {
                let _ = wake.unbounded_send(());
            }),
        )
        .map_err(|e| {
            ended_card(
                "SSH tunnel failed",
                format!("Couldn't start the tunnel: {e}"),
                &[Button::Reconnect, Button::Close],
            )
        })?;
        Ok((pipe, tunnel))
    }

    /// Starts a tunnelled attempt now.
    fn launch(&mut self, request: Request, sequence: Sequence, cx: &mut Context<Self>) {
        match self.open_tunnel(&request) {
            Ok((pipe, tunnel)) => {
                self.session = Some(Session::new(pipe, sequence));
                self.tunnel = Some(tunnel);
                self.request = Some(request);
                self.phase = Phase::Connecting(Stage::Connecting);
            }
            Err(card) => self.end(card, None, cx),
        }
        cx.notify();
    }

    /// Starts a tunnelled attempt once the earlier attempts' ssh are gone (review VNC-TUNNEL-R1 M4). Waits on its
    /// own thread; the UI only gets the answer.
    fn launch_when_closed(&mut self, request: Request, sequence: Sequence, cx: &mut Context<Self>) {
        self.launches += 1;
        let launch = self.launches;
        self.pending = Some((request, sequence));
        let handles = std::mem::take(&mut self.closing);
        let (tx, rx) = futures::channel::oneshot::channel::<()>();
        let waited = std::thread::Builder::new()
            .name("vnc-ssh-wait".into())
            .spawn(move || {
                for h in handles {
                    let _ = h.join();
                }
                let _ = tx.send(());
            });
        if waited.is_err() {
            self.pending = None;
            self.end(
                ended_card(
                    "SSH tunnel failed",
                    "Couldn't wait for the previous SSH tunnel to end.",
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            );
            return;
        }
        cx.spawn(async move |this, cx| {
            let _ = rx.await;
            let _ = this.update(cx, |v, cx| {
                if v.launches == launch
                    && let Some((r, s)) = v.pending.take()
                {
                    v.launch(r, s, cx);
                }
            });
        })
        .detach();
    }

    /// The helper ended or is ending: its tunnel's own end is no longer shown, and ssh gets the clean end (review
    /// VNC-TUNNEL-R1 M6) on its own thread. A waiting launch is cancelled.
    fn close_tunnel(&mut self) {
        if let Some(t) = self.tunnel.take() {
            t.mark_ending();
            self.closing.extend(t.close(self.limits()));
        }
        self.pending = None;
        self.launches += 1;
    }

    /// A terminal event from the helper was accepted under a card that stays: ssh's end after it is never shown
    /// as the tunnel's (review VNC-TUNNEL-R1 M4).
    fn tunnel_ending(&self) {
        if let Some(t) = &self.tunnel {
            t.mark_ending();
        }
    }

    /// The tunnel decided the end (review VNC-TUNNEL-R2 S1, S2): its card replaces whatever the helper reports, and
    /// the helper is stopped. Read before the helper's events. `true` when the attempt ended here.
    fn tunnel_ended(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(o) = self.tunnel.as_ref().and_then(|t| t.outcome()) else {
            return false;
        };
        let (end, lines) = match o {
            // ssh ended cleanly after server bytes: the helper got the end of the stream and reports it itself.
            Outcome::Clean => return false,
            Outcome::NoServerByte => (TunnelEnd::ForwardClosed, Vec::new()),
            Outcome::NoAnswer => (TunnelEnd::NoAnswer, Vec::new()),
            Outcome::Failed {
                failure,
                status,
                lines,
            } => (tunnel_end(failure, status), lines),
            Outcome::Died { how, lines } => (
                TunnelEnd::Died(match how {
                    Lost::StoppedAnswering => TunnelLost::StoppedAnswering,
                    Lost::ClosedByServer => TunnelLost::ClosedByServer,
                    Lost::Lost => TunnelLost::Lost,
                }),
                lines,
            ),
        };
        let lines = if lines.is_empty() {
            self.tunnel.as_ref().map(|t| t.lines()).unwrap_or_default()
        } else {
            lines
        };
        if let Some(t) = self.tunnel.take() {
            self.closing.extend(t.stop());
        }
        self.end_tunnel(end, &lines, cx);
        true
    }

    /// Ends the attempt with a tunnel card; ssh's last lines go under Details only, escaped and capped (review
    /// VNC-TUNNEL-R1 M10).
    fn end_tunnel(&mut self, end: TunnelEnd, lines: &[String], cx: &mut Context<Self>) {
        let card = policy::tunnel_card(end, &self.names.clone().unwrap_or_default());
        let detail = (!lines.is_empty()).then(|| policy::ssh_details(lines));
        self.end(card, detail, cx);
        self.detail_from_ssh = true;
    }

    /// Until the first server byte the card says the tunnel is opening (review VNC-TUNNEL-R1 M4).
    fn tunnel_opening(&self) -> bool {
        self.carrier.is_some()
            && (self.pending.is_some() || self.tunnel.as_ref().is_some_and(|t| !t.first_byte()))
    }

    /// The card when a retry's request has nothing left once the record and pin read now are applied (another tab
    /// may have recorded TLS or trusted a certificate since the card came; review VNC-VIEW-R1 M3).
    fn nothing_left_card(&self) -> Card {
        Card {
            kind: CardKind::Policy,
            title: "Not connected: TLS required".into(),
            body: format!(
                "Since this card came, {} was marked as using TLS (it connected with TLS, a certificate was trusted \
                 for it, or Require TLS was turned on), and this attempt had no TLS. MyXterm stopped before \
                 sending a password or any input.",
                self.address()
            ),
            buttons: vec![Button::Reconnect, Button::Close],
        }
    }

    /// Starts an attempt. The order (VNC-UI-R4 M1): the pin, the record, the PROD arm, the engine; an unreadable
    /// pin or record file stops before anything else.
    fn start(&mut self, how: Attempt, window: &mut Window, cx: &mut Context<Self>) {
        // A new attempt takes the edited session's identity; a retry keeps the one it retries.
        if matches!(how, Attempt::New { .. }) {
            self.host = self.entry.host.trim().to_string();
            self.port = self.entry.port.unwrap_or(VNC_PORT);
            // The via identity (review VNC-TUNNEL-R1 B2): the tunnel session's `host:port`, read now and kept by
            // retries. Whether that session may carry the tunnel is checked after the PROD arm (M4).
            self.via = None;
            self.carrier = None;
            self.names = None;
            if let Some(v) = self.via_now() {
                let ssh = via_addr(&v.host, v.port.unwrap_or(22));
                self.names = Some(TunnelNames {
                    via: v.name.clone(),
                    ssh: ssh.clone(),
                    target: String::new(),
                    jump: v.jump.as_deref().is_some_and(|j| !j.trim().is_empty()),
                });
                self.via = Some(ssh);
            }
            self.path = policy::path_for(self.via.as_deref().map(via_host), &self.host);
            let target = self.address();
            if let Some(n) = &mut self.names {
                n.target = target;
            }
        }
        if let Err(m) = crate::remote_desktop::target(&self.entry) {
            self.end(
                ended_card(
                    "Can't connect",
                    format!("{m}. Edit the session."),
                    &[Button::EditSession, Button::Close],
                ),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        let pin = match self.read_pin() {
            Ok(pin) => pin,
            Err(m) => {
                self.end(ended_card("Not connected", m, &[Button::Close]), None, cx);
                cx.notify();
                return;
            }
        };
        let record = match self.read_record() {
            Ok(w) => w,
            Err(m) => {
                self.end(ended_card("Not connected", m, &[Button::Close]), None, cx);
                cx.notify();
                return;
            }
        };
        if matches!(how, Attempt::New { arm: true })
            && self.prod
            && !self.confirm(Armed::Connect, cx)
        {
            return;
        }
        // After the PROD arm and before anything is spawned (review VNC-TUNNEL-R1 M4, M9; VNC-TUNNEL-R2 S4).
        if matches!(how, Attempt::New { .. }) && self.entry.desktop.tunnel_via.is_some() {
            match self.check_via() {
                Ok(carrier) => self.carrier = Some(carrier),
                Err(end) => {
                    self.end_tunnel(end, &[], cx);
                    cx.notify();
                    return;
                }
            }
        }
        let (allowed, narrowed) = policy::allowed_for(
            self.prod,
            self.path,
            self.entry.desktop.require_tls,
            record,
            pin.is_some(),
        );
        // Review VNC-TUNNEL-GATE B6: a retry keeps the route it retries; a session whose route was edited since (a
        // tunnel added or removed) starts nothing until Reconnect reads the new one.
        if !matches!(how, Attempt::New { .. })
            && self.entry.desktop.tunnel_via.is_some() != self.carrier.is_some()
        {
            self.end(route_changed_card(), None, cx);
            cx.notify();
            return;
        }
        let again = matches!(how, Attempt::Again);
        let (retried, no_record) = match how {
            Attempt::New { .. } => (None, false),
            Attempt::Again => (self.request.clone(), self.no_record),
            Attempt::Trusting(r) => (Some(r), false),
            Attempt::WithoutTls(r) => (Some(r), true),
        };
        let request = match retried {
            // A retry never allows more than the record and pin read now (review VNC-VIEW-R1 M3).
            Some(mut r) => {
                r.allowed &= allowed;
                if pin.is_some() {
                    r.pin = pin;
                }
                if r.allowed == 0 {
                    let card = self.nothing_left_card();
                    self.end(card, None, cx);
                    cx.notify();
                    return;
                }
                r
            }
            // Through a tunnel the helper gets no address at all, only the name its certificate must carry (review
            // VNC-TUNNEL-R1 M2).
            None if self.carrier.is_some() => Request {
                transport: Transport::Relay,
                host: String::new(),
                port: 0,
                tls_name: self.host.clone(),
                allowed,
                max_width: MAX_SIDE,
                max_height: MAX_SIDE,
                max_pixels: if std::mem::take(&mut self.larger_once) {
                    MAX_PIXELS
                } else {
                    DEFAULT_MAX_PIXELS
                },
                pin,
                clipboard: self.clipboard_setting(),
            },
            None => Request {
                transport: Transport::Tcp,
                host: self.host.clone(),
                port: self.port,
                tls_name: self.host.clone(),
                allowed,
                max_width: MAX_SIDE,
                max_height: MAX_SIDE,
                max_pixels: if std::mem::take(&mut self.larger_once) {
                    MAX_PIXELS
                } else {
                    DEFAULT_MAX_PIXELS
                },
                pin,
                clipboard: self.clipboard_setting(),
            },
        };
        // ssh starts exactly when the helper is told to speak through it: a direct request under a tunnel (or the
        // reverse) is never spawned.
        if (request.transport == Transport::Relay) != self.carrier.is_some() {
            self.end(route_changed_card(), None, cx);
            cx.notify();
            return;
        }
        self.armed = None;
        self.card_error = None;
        self.card_note = None;
        self.notice = None;
        self.details_open = false;
        self.verified = None;
        self.asking = None;
        self.retry = None;
        self.facts = Facts::default();
        self.stopped_waiting = None;
        self.restarted = again;
        if !again {
            // A restart keeps the card's answers (and its tick) for the same questions; anything else starts over,
            // the typed password included (round 2, N2).
            self.plain_ok = false;
            self.answer_go = None;
            self.answer_password = None;
            self.password.update(cx, |p, cx| p.clear(cx));
        }
        self.answered_go = None;
        self.no_record = no_record;
        // A new attempt: whatever was read or held for the last one is dropped (and wiped).
        self.attempt += 1;
        self.password_nonce = None;
        self.held = None;
        self.vault_task = None;
        self.saved_note = None;
        self.clipboard_reset();
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.close_tunnel();
        self.detail_from_ssh = false;
        self.record = record;
        self.narrowed = narrowed;
        let route = Route {
            prod: self.prod,
            path: self.path,
        };
        let sequence = Sequence::new(request.clone(), route);
        if self.carrier.is_some() {
            self.phase = Phase::Connecting(Stage::Connecting);
            self.remote = (0, 0);
            self.focus_card = true;
            window.focus(&self.focus, cx);
            self.closing.retain(|h| !h.is_finished());
            if self.closing.is_empty() {
                self.launch(request, sequence, cx);
            } else {
                self.launch_when_closed(request, sequence, cx);
            }
            cx.notify();
            return;
        }
        match self.spawn(&request) {
            Ok(pipe) => {
                self.session = Some(Session::new(pipe, sequence));
                self.request = Some(request);
                self.phase = Phase::Connecting(Stage::Connecting);
                self.remote = (0, 0);
                self.focus_card = true;
                window.focus(&self.focus, cx);
            }
            Err(card) => self.end(card, None, cx),
        }
        cx.notify();
    }

    fn context(&self, has_detail: bool) -> policy::Context {
        let seq = self.session.as_ref().map(|s| s.sequence());
        policy::Context {
            prod: self.prod,
            narrowed: self.narrowed,
            offered: seq.and_then(|s| s.offered()),
            can_retry_without_tls: seq.is_some_and(|s| s.retry_without_tls().is_some()),
            minor: seq.map_or(self.facts.minor, |s| s.minor()),
            has_detail,
            tunnel: self.tunnel_context(),
        }
    }

    /// What the shown card asks: the choice, the security it will have and the certificate.
    fn question(&self) -> Option<Question> {
        let s = self.session.as_ref()?.sequence();
        Some(Question {
            chosen: s.chosen()?,
            auth: s.auth(),
            tls: self.verified.is_some(),
            sha256: self.verified,
        })
    }

    /// Copies what the live sequence knows into [`Facts`], for the cards.
    fn note_facts(&mut self) {
        if let Some(s) = &self.session {
            let q = s.sequence();
            self.facts = Facts {
                minor: q.minor(),
                chosen: q.chosen(),
                unencrypted: q.unencrypted(),
                auth: q.auth(),
                pinned: q.request().pin.is_some(),
            };
        }
    }

    /// The restarted attempt asked something else than the answer it carries: the answer is dropped, the password
    /// wiped and the card says why it asks again.
    fn asks_else(&mut self, cx: &mut Context<Self>) {
        self.answer_go = None;
        self.answer_password = None;
        self.password.update(cx, |p, cx| p.clear(cx));
        self.card_note = Some(ASKS_ELSE);
    }

    /// Everything the helper sent since the last wake-up.
    fn pump(&mut self, cx: &mut Context<Self>) {
        if self.tunnel_ended(cx) {
            cx.notify();
            return;
        }
        let mut ups = Vec::new();
        match &mut self.session {
            Some(s) => s.poll(&mut ups),
            None => return,
        }
        for u in ups {
            if self.session.is_none() {
                break;
            }
            match u {
                Update::Event(e) => self.event(e, cx),
                Update::Exited(why) => self.exited(why, cx),
            }
        }
        self.flush();
        cx.notify();
    }

    fn exited(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        self.held = None;
        match &self.phase {
            // These cards stay: the helper ended under them, the answer starts a new attempt.
            Phase::Trust(_) | Phase::Changed { .. } | Phase::Ended { .. } => {
                if let Some(s) = &mut self.session {
                    s.disconnect();
                }
                self.session = None;
                self.close_tunnel();
            }
            Phase::Unencrypted | Phase::Password(_) if self.stopped_waiting.is_some() => {
                self.session = None;
                self.close_tunnel();
            }
            _ => self.end(
                ended_card(
                    "VNC engine stopped",
                    engine_stopped_text(why.as_deref()),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
        }
    }

    fn event(&mut self, e: Event, cx: &mut Context<Self>) {
        self.note_facts();
        match e {
            Event::HelloAck { .. } | Event::TlsSubtype { .. } | Event::FrameEnd => {}
            Event::Stage(s) => {
                if matches!(self.phase, Phase::Connecting(_)) {
                    self.phase = Phase::Connecting(s);
                }
            }
            Event::Security { .. } => self.security(cx),
            Event::TlsVerified { sha256 } => self.verified = Some(sha256),
            Event::CertUntrusted(info) => {
                self.held = None;
                self.tunnel_ending();
                self.retry = self
                    .session
                    .as_ref()
                    .and_then(|s| s.sequence().retry_trusting());
                self.phase = Phase::Trust(info);
                self.focus_card = true;
            }
            Event::CertChanged { pinned, presented } => {
                self.held = None;
                self.tunnel_ending();
                self.phase = Phase::Changed { pinned, presented };
                self.focus_card = true;
            }
            Event::NeedPassword { kind, nonce } => {
                let q = self.question();
                self.asking = q;
                self.phase = Phase::Password(kind);
                self.password_nonce = Some(nonce);
                self.remember_offer = self.remember_now();
                match self.answer_password.take() {
                    Some(a) if Some(a) == q => {
                        // The restarted attempt answers with what the card chose, unless what it can do with the
                        // saved password changed meanwhile (refused in another tab, the session edited): then the
                        // card asks again, the typed password kept.
                        let before = self.saved_use;
                        self.saved_use = self.saved_use_now();
                        if self.saved_use == before {
                            self.submit_password(cx);
                            return;
                        }
                    }
                    Some(_) => self.asks_else(cx),
                    None => {}
                }
                self.ask_saved(kind, nonce, cx);
            }
            Event::Connected {
                width, height, tls, ..
            } => {
                self.connected(width, height, tls);
                // Only now is a password held for Remember known to be right: store it.
                self.store_held(cx);
                // Nothing typed for a card outlives the connection (round 2, N2); the pane takes the focus (N3).
                self.password.update(cx, |p, cx| p.clear(cx));
                self.focus_card = true;
            }
            Event::Resize { width, height } => self.remote = (width, height),
            Event::Bell => {
                let now = Instant::now();
                if self.bell.is_none_or(|b| now.duration_since(b) >= BELL) {
                    self.bell = Some(now);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(BELL).await;
                        let _ = this.update(cx, |_, cx| cx.notify());
                    })
                    .detach();
                }
            }
            Event::CutTextDropped { .. } => {
                if !self.cut_text_noted {
                    self.cut_text_noted = true;
                    self.notice = Some((CLIPBOARD_OFF_NOTICE.into(), false));
                }
            }
            Event::CutText(text) => self.remote_text(text, cx),
            Event::RemoteClipboard(state) => self.remote_news(state, cx),
            // Read from the sequence when text is sent.
            Event::ClipboardCaps(_) => {}
            Event::ClipOfferLapsed => {
                // The remote never took the text (it lapsed, or the tab was hidden): the next paste of it sends it
                // again. A hidden tab shows no notice.
                self.last_sent = None;
                if self.visible {
                    self.notice = Some((OFFER_LAPSED.into(), true));
                }
                cx.notify();
            }
            // Input waits for the picture: `refreshing()` and `input_on()` read the sequence.
            Event::Refreshed { .. } => {}
            Event::Closed { .. } => self.end(
                ended_card(
                    "Disconnected",
                    "The server closed the connection (the computer was shut down, the user logged out, or the \
                     VNC server stopped).",
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
            Event::Failed {
                kind,
                numbers,
                detail,
                ..
            } => self.failed(kind, &numbers, detail.as_str(), cx),
            // The reader hands wire frames to the relay; the Sequence refuses them before they could get here.
            Event::Wire(_) | Event::WireAck { .. } => {}
        }
    }

    /// The security choice arrived: go on, ask first, or refuse.
    fn security(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.session else { return };
        let unencrypted = s.sequence().unencrypted();
        if unencrypted && policy::prod_needs_tls(self.prod, self.path) {
            // PROD never connects without TLS past the SSH server (the Sequence refuses `Go` as well).
            self.end(
                policy::prod_unencrypted_card_for(self.tunnel_context().as_ref()),
                None,
                cx,
            );
            return;
        }
        if policy::ask_before_unencrypted(self.path, unencrypted, self.record) {
            let q = self.question();
            self.asking = q;
            match self.answer_go.take() {
                Some(a) if Some(a) == q => {
                    self.go(cx);
                    return;
                }
                Some(_) => self.asks_else(cx),
                None => {}
            }
            self.phase = Phase::Unencrypted;
            self.focus_card = true;
            return;
        }
        self.answer_go = None;
        self.go(cx);
    }

    fn go(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &mut self.session else { return };
        match s.go() {
            Ok(()) => {
                self.answered_go = self.asking;
                self.phase = Phase::Connecting(Stage::Negotiating);
                // Connecting focuses the pane, not a vanished button (round 2, N3).
                self.focus_card = true;
                self.note_facts();
                let _ = self.drain.unbounded_send(());
            }
            // The Sequence refuses: PROD without TLS past the SSH server, or nothing to proceed with. Nothing more
            // is sent either way.
            Err(_) => {
                let card = if policy::prod_needs_tls(self.prod, self.path) || self.narrowed.prod {
                    policy::prod_unencrypted_card()
                } else {
                    Card {
                        kind: CardKind::Policy,
                        title: "Not connected".into(),
                        body: "MyXterm's checks refused to go on with this connection. MyXterm stopped before \
                               sending a password or any input."
                            .into(),
                        buttons: vec![Button::Reconnect, Button::Close],
                    }
                };
                self.end(card, None, cx);
            }
        }
    }

    fn connected(&mut self, width: u16, height: u16, tls: bool) {
        self.phase = Phase::Connected;
        self.remote = (width, height);
        self.asking = None;
        self.stopped_waiting = None;
        self.answer_go = None;
        self.answer_password = None;
        self.answered_go = None;
        self.restarted = false;
        self.card_note = None;
        if self.prod {
            self.view_only = true;
        }
        // A tab hidden while it connected says so now (the Sequence starts shown; review VNC-VIEW-R1 M4).
        if !self.visible
            && let Some(s) = &mut self.session
        {
            s.visible(false);
            let _ = self.drain.unbounded_send(());
        }
        let verified = tls && self.verified.is_some();
        if let Some(word) = policy::record_to_write(
            self.prod,
            self.path,
            self.record,
            verified,
            self.plain_ok,
            self.no_record,
        ) && let Some(p) = &self.records_file
        {
            let saved = Records::open(p)
                .and_then(|mut r| r.record(self.via.as_deref(), &self.host, self.port, word));
            if let Err(e) = saved {
                self.notice = Some((
                    format!(
                        "Connected, but MyXterm couldn't note that {} uses {}: {e}",
                        self.address(),
                        if word == Word::Tls { "TLS" } else { "no TLS" }
                    ),
                    true,
                ));
            }
        }
    }

    fn failed(
        &mut self,
        kind: FailKind,
        numbers: &[u32; 10],
        detail: &str,
        cx: &mut Context<Self>,
    ) {
        // Whatever ended the attempt, a password held for Remember is wiped.
        self.held = None;
        // A card waiting for the user outlives the server's wait once (VNC-UI-R4 M5); a second stop in a row, or
        // MyXterm's own 5-minute wait, ends with the normal card.
        if matches!(self.phase, Phase::Unencrypted | Phase::Password(_))
            && policy::server_stopped_waiting(kind, numbers)
            && !self.restarted
            && self.asking.is_some()
        {
            self.stopped_waiting = self.asking;
            return;
        }
        // The trust card stays: its answer is a new attempt.
        if matches!(self.phase, Phase::Trust(_) | Phase::Changed { .. }) {
            return;
        }
        if kind == FailKind::VeNCryptNoX509 {
            self.retry = self
                .session
                .as_ref()
                .and_then(|s| s.sequence().retry_without_tls());
        }
        let detail = (!detail.is_empty()).then(|| detail.to_string());
        // The server refused the saved password this attempt sent: never a second try by the tab (a lockout risk);
        // it is not released again in this run until it is updated.
        if policy::refuses_saved(kind, numbers, self.sent_saved == Some(self.attempt))
            && let Some((id, _)) = &self.credential
        {
            crate::ssh_tab::mark_rejected(id);
            let card = policy::saved_refused_card(&self.address());
            self.end(card, detail, cx);
            return;
        }
        let card = policy::card_for(kind, numbers, &self.context(detail.is_some()));
        self.end(card, detail, cx);
    }

    fn submit_unencrypted(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Unencrypted) {
            return;
        }
        if self.stopped_waiting.is_some() || self.session.is_none() {
            self.restart_after_wait(cx);
            return;
        }
        self.go(cx);
        cx.notify();
    }

    /// The server stopped waiting while the card was up: the answer starts a new attempt with the same request,
    /// which gives this answer (and the first-unencrypted one this attempt gave) by itself once.
    fn restart_after_wait(&mut self, cx: &mut Context<Self>) {
        let q = self.stopped_waiting.or(self.asking);
        match self.phase {
            Phase::Unencrypted => {
                self.answer_go = q;
                self.answer_password = None;
            }
            Phase::Password(_) => {
                self.answer_go = self.answered_go;
                self.answer_password = q;
            }
            _ => {}
        }
        self.pending_restart = true;
        cx.notify();
    }

    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Phase::Password(kind) = self.phase else {
            return;
        };
        let saved = self.using_saved();
        if !saved && let Some(why) = self.password.read(cx).input_problem() {
            self.card_error = Some(crate::secure_input::problem_text(why).into());
            cx.notify();
            return;
        }
        // An empty password is an answer too (some servers take one).
        if self.stopped_waiting.is_some() || self.session.is_none() {
            // The field keeps the password (and the card its ticks) for the new attempt's same question.
            self.restart_after_wait(cx);
            return;
        }
        // "Use the saved password": released now, on this press (PROD, "Trust once").
        if saved {
            if let (Some((_, encrypted)), Some(nonce)) = (self.saved_row(), self.password_nonce) {
                self.card_error = None;
                self.card_note = None;
                self.send_saved(kind, nonce, encrypted, cx);
            }
            return;
        }
        let mut typed_user = None;
        let user = if kind == CredentialKind::UserPassword {
            let u = self.user.read(cx).text();
            if u.trim().is_empty() {
                self.card_error = Some("Type the user name.".into());
                cx.notify();
                return;
            }
            typed_user = Some(u.trim().to_string());
            match Secret::new(zeroize::Zeroizing::new(u.trim().to_string())) {
                Some(s) => Some(s),
                None => {
                    self.card_error = Some("The user name is too long.".into());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let secret = self.password.update(cx, |p, cx| p.take_zeroizing(cx));
        // Held only until this attempt's outcome: stored after `Connected`, wiped on anything else.
        let hold = self.hold(&secret, typed_user.as_deref());
        let Some(secret) = Secret::new(secret) else {
            self.card_error = Some("The password is too long.".into());
            cx.notify();
            return;
        };
        let attempt = self.attempt;
        let Some(s) = &mut self.session else { return };
        match s.credentials(user, secret) {
            Ok(()) => {
                self.held = hold.map(|h| (attempt, h));
                self.card_error = None;
                self.card_note = None;
                self.phase = Phase::Connecting(Stage::Authenticating);
                self.focus_card = true;
                let _ = self.drain.unbounded_send(());
            }
            Err(v) => self.end(
                ended_card(
                    "VNC engine error",
                    format!("The password could not be sent ({}).", v.0),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
        }
        cx.notify();
    }

    /// "Always trust for this host and port" (`save`): pin it (first use only) and connect again with exactly that
    /// certificate. "Trust once": the same attempt, nothing written; the next connection asks again.
    fn trust(&mut self, save: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Trust(info) = &self.phase else {
            return;
        };
        if !save {
            match self.retry.take() {
                Some(r) => self.start(Attempt::Trusting(r), window, cx),
                None => self.end(
                    ended_card(
                        "Not connected",
                        "This attempt can't be retried with the certificate. Reconnect to see it again.",
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
                    cx,
                ),
            }
            cx.notify();
            return;
        }
        let sha = info.sha256;
        let saved = self
            .pins_file
            .clone()
            .ok_or_else(|| "no data folder".to_string())
            .and_then(|p| Ok((p, self.scope()?)))
            .and_then(|(p, scope)| {
                myxterm_tlstrust::pins::PinStore::open(&p)
                    .and_then(|mut s| s.insert_new(&scope, &self.host, self.port, CertPin(sha)))
                    .map_err(|e| e.to_string())
            });
        match saved {
            // The pin narrows the next attempts to TLS (the record follows once it connects).
            Ok(true) => match self.retry.take() {
                Some(r) => self.start(Attempt::Trusting(r), window, cx),
                None => self.end(
                    ended_card(
                        "Certificate trusted",
                        "The certificate is trusted for this host and port. Reconnect to use it.",
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
                    cx,
                ),
            },
            Ok(false) => self.end(
                ended_card(
                    "Not connected",
                    format!(
                        "A certificate is already trusted for {}. MyXterm doesn't replace it from here.",
                        self.address()
                    ),
                    &[Button::Close],
                ),
                None,
                cx,
            ),
            Err(e) => self.end(
                ended_card(
                    "Not connected",
                    format!("Couldn't save the trusted certificate: {e}"),
                    &[Button::Close],
                ),
                None,
                cx,
            ),
        }
        cx.notify();
    }

    /// The user ended the session (strip, a card's Cancel or Disconnect, Escape on a card).
    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.end(
            ended_card(
                "Disconnected",
                "You ended the session.",
                &[Button::Reconnect, Button::Close],
            ),
            None,
            cx,
        );
        cx.notify();
    }

    fn press(&mut self, b: Button, window: &mut Window, cx: &mut Context<Self>) {
        match b {
            Button::Disconnect => self.disconnect(cx),
            Button::Close => cx.emit(VncEvent::Close),
            Button::Reconnect => self.reconnect(false, window, cx),
            Button::ReconnectLarger => self.reconnect(true, window, cx),
            Button::EditSession => cx.emit(VncEvent::EditSession(self.entry.id.clone())),
            // Never for PROD (not shown there either).
            Button::SystemClient if self.prod => {}
            Button::SystemClient => {
                cx.emit(VncEvent::OpenInSystemClient(Box::new(self.entry.clone())))
            }
            Button::OpenSshSession => {
                if let Some(id) = self.entry.desktop.tunnel_via.clone() {
                    cx.emit(VncEvent::OpenSshSession(id));
                }
            }
            Button::ForgetSavedPassword => self.forget_saved(cx),
            Button::ConnectWithoutTls if self.prod => self.reconnect(false, window, cx),
            Button::ConnectWithoutTls => match self.retry.take() {
                Some(r) => self.start(Attempt::WithoutTls(r), window, cx),
                None => self.connect(window, cx),
            },
        }
    }

    /// A PROD confirmation: true on the second press within [`ARM`].
    fn confirm(&mut self, what: Armed, cx: &mut Context<Self>) -> bool {
        let now = Instant::now();
        if self
            .armed
            .is_some_and(|(a, at)| a == what && now.duration_since(at) < ARM)
        {
            self.armed = None;
            return true;
        }
        self.armed = Some((what, now));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ARM).await;
            let _ = this.update(cx, |v, cx| {
                if v.armed.is_some_and(|(_, at)| at.elapsed() >= ARM) {
                    v.armed = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
        false
    }

    fn is_armed(&self, what: Armed) -> bool {
        self.armed
            .is_some_and(|(a, at)| a == what && at.elapsed() < ARM)
    }

    /// The start card's Connect: on PROD the first press arms (after the pin and the record were read).
    fn start_pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(Attempt::New { arm: true }, window, cx);
    }

    fn toggle_view_only(&mut self, cx: &mut Context<Self>) {
        if self.view_only {
            if self.prod && !self.confirm(Armed::Control, cx) {
                return;
            }
            self.view_only = false;
        } else {
            self.release_keyboard(cx);
            self.view_only = true;
        }
        self.menu = None;
        cx.notify();
    }

    fn ctrl_alt_del(&mut self, cx: &mut Context<Self>) {
        if !self.input_on() {
            return;
        }
        if self.prod && !self.confirm(Armed::CtrlAltDel, cx) {
            return;
        }
        self.menu = None;
        let out = self.keyboard.ctrl_alt_del();
        self.send(&out);
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.session {
            s.refresh();
            let _ = self.drain.unbounded_send(());
        }
        self.menu = None;
        cx.notify();
    }

    /// Whether input goes to the remote (VNC-UI-R4 M8): connected, shown, the picture up to date
    /// (`input_allowed`), not view-only.
    fn input_on(&self) -> bool {
        matches!(self.phase, Phase::Connected)
            && !self.view_only
            && self.visible
            && self
                .session
                .as_ref()
                .is_some_and(|s| s.sequence().input_allowed())
    }

    /// Sends input commands. A refused command resets the keyboard (VNC-UI-R4 M3): a modifier the view believes
    /// held may never have reached the server.
    fn send(&mut self, cmds: &[myxterm_vnc::proto::Command]) {
        if cmds.is_empty() {
            return;
        }
        #[cfg(test)]
        self.sent_for_test
            .extend(cmds.iter().map(|c| format!("{c:?}")));
        let Some(s) = &mut self.session else { return };
        if !s.input(cmds) {
            let reset = self.keyboard.release_all();
            s.input(&reset);
            if s.take_refused() > 0 {
                self.notice = Some((
                    "Input faster than the connection accepts: some keys were not sent.".into(),
                    true,
                ));
            }
        }
        if s.backlog() > 0 {
            let _ = self.drain.unbounded_send(());
        }
    }

    /// Sends what waits; true while something still waits.
    fn flush(&mut self) -> bool {
        match &mut self.session {
            Some(s) => {
                s.flush();
                s.backlog() > 0
            }
            None => false,
        }
    }

    fn intercept(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.captured || !self.input_on() || !self.focus.is_focused(window) {
            return false;
        }
        if self.marked.is_some() {
            return false;
        }
        self.keyboard.note_down(&k.key);
        if is_release_chord(k) {
            self.release_keyboard(cx);
            return true;
        }
        if os_reserved(k) {
            return false;
        }
        // Text goes through the OS text-input system (see `replace_text_in_range`).
        if is_text_key(&k.key, k.key_char.as_deref(), mods(&k.modifiers)) {
            return false;
        }
        // With the clipboard on, ⌘C, ⌘X and ⌘V go as Ctrl on macOS (as in RDP tabs); off, ⌘ stays Super.
        let on = self.clipboard_mode() == ClipboardMode::Text;
        let m = if on {
            clipboard_chord(&k.key, mods(&k.modifiers), cfg!(target_os = "macos"))
        } else {
            mods(&k.modifiers)
        };
        if on && is_paste(&k.key, m) && !self.paste(Act::PasteChord, window, cx) {
            return true; // held back: nothing was sent (a PROD confirmation, or text that can't go)
        }
        if is_copy(&k.key, m) {
            self.copy_chord = Some(Instant::now());
        }
        let out = self.keyboard.key_down(&k.key, k.key_char.as_deref(), m);
        self.last_input = Some(Instant::now());
        self.send(&out);
        true
    }

    /// The user pasted (`act`): sends the clipboard's text first when [`clip::may_send`] allows it. False: the paste
    /// chord must not go either (a PROD confirmation is asked, or the text can't be sent and the remote would paste
    /// something else).
    fn paste(&mut self, act: Act, window: &Window, cx: &mut Context<Self>) -> bool {
        let mut check = SendCheck {
            act,
            connected: matches!(self.phase, Phase::Connected),
            input_on: self.input_on(),
            captured: self.captured,
            focused: self.focus.is_focused(window),
            mode: self.clipboard_mode(),
            prod: self.prod,
            plain_leg: self.plain_leg(),
            multi_line: false,
            confirmed: false,
        };
        if !clip::may_send(&check) {
            // Nothing would be sent whatever the text (PROD on an unencrypted leg): the chord goes as typed.
            return true;
        }
        let text = cx.read_from_clipboard().and_then(|i| i.text());
        let out = text.as_deref().map_or(Outgoing::Empty, clip::local_text);
        let (text, latin1) = match out {
            Outgoing::Send { text, latin1 } => (text, latin1),
            Outgoing::Empty => {
                // No text (an image, files, nothing): a chord still pastes the remote's own clipboard.
                if act == Act::MenuItem {
                    self.notice = Some(("The clipboard holds no text.".into(), true));
                    cx.notify();
                }
                return true;
            }
            Outgoing::TooLarge => {
                self.notice = Some((
                    "The clipboard holds more than 16 KB of text: it wasn't sent to the remote."
                        .into(),
                    true,
                ));
                cx.notify();
                return false;
            }
        };
        // UTF-8 when the server's caps take it, else Latin-1 or nothing (the same table the helper checks).
        let caps = self.session.as_ref().and_then(|s| s.sequence().clip_caps());
        let Some(wire) = clip::route(caps, text.wire_size(), latin1).wire() else {
            self.notice = Some((
                "This server's clipboard carries Western European text only; the clipboard has other \
                 characters, so nothing was sent."
                    .into(),
                true,
            ));
            cx.notify();
            return false;
        };
        let fp = text.fingerprint();
        check.multi_line = text.lines() > 1;
        check.confirmed = self
            .prod_paste
            .is_some_and(|(h, at)| h == fp && at.elapsed() <= PROD_CONFIRM_WINDOW);
        if clip::needs_confirm(&check) {
            self.prod_paste = Some((fp, Instant::now()));
            self.notice = Some((
                format!(
                    "PROD host: press paste again within 5 s to paste {} lines into {}.",
                    text.lines(),
                    self.host
                ),
                true,
            ));
            cx.notify();
            return false;
        }
        if check.confirmed {
            self.prod_paste = None;
            self.notice = None;
        }
        // The remote has this text already (it copied it, or it was sent and nothing was copied since).
        if !clip::may_send(&check) || Some(fp) == self.remote_echo || Some(fp) == self.last_sent {
            return true;
        }
        let Some(s) = &mut self.session else {
            return true;
        };
        if s.cut_text(wire, text).is_err() {
            // Refused (not connected any more, or the clipboard is off): the key would paste something else.
            return false;
        }
        #[cfg(test)]
        self.sent_for_test.push("CutText".into());
        self.last_sent = Some(fp);
        // The remote's clipboard is now this text, not what it copied before or said it holds.
        self.remote_echo = None;
        self.remote_available = false;
        if check.plain_leg && !self.plain_noted {
            self.plain_noted = true;
            let address = self.address();
            self.notice = Some((
                match (&self.names, self.path) {
                    (Some(n), Path::TunnelOnward | Path::TunnelSameHost) => format!(
                        "Pasted text is encrypted to \u{201c}{}\u{201d}, then goes to {address} unencrypted.",
                        n.via
                    ),
                    _ => format!(
                        "Pasted text goes to {address} unencrypted: it can be read on the network."
                    ),
                },
                true,
            ));
            cx.notify();
        }
        let _ = self.drain.unbounded_send(());
        true
    }

    /// "Send clipboard text" in the strip menu: the same rule as a paste chord, without the key.
    fn send_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.clipboard_mode() == ClipboardMode::Text && self.input_on() {
            self.paste(Act::MenuItem, window, cx);
        }
        self.menu = None;
        cx.notify();
    }

    /// Text the remote copied: to the OS clipboard right after the user worked in the tab (on a route with an
    /// unencrypted leg, right after a copy chord), otherwise held for "Copy remote text".
    /// Text "Copy remote text" asked for is written too, within [`PULL_WINDOW`] of the click.
    fn remote_text(&mut self, text: RemoteText, cx: &mut Context<Self>) {
        // The remote's clipboard changed: the next paste sends again, whatever it copied before
        // (`copy_remote` records this text when it reaches the local clipboard).
        self.last_sent = None;
        self.remote_echo = None;
        self.remote_available = false;
        if self
            .pull
            .take()
            .is_some_and(|at| at.elapsed() <= PULL_WINDOW)
        {
            self.copy_remote(text, cx);
            self.notice = Some(("Remote text is on your clipboard.".into(), false));
        } else if self.remote_writes() {
            self.copy_remote(text, cx);
        } else {
            self.remote_held = Some(text);
        }
        cx.notify();
    }

    /// Rule A3: remote clipboard text may go on the local clipboard now (right after the user worked in the
    /// captured tab; on a route with an unencrypted leg, right after a copy chord).
    fn remote_writes(&self) -> bool {
        let plain = self.plain_leg();
        let since = if plain {
            self.copy_chord
        } else {
            self.last_input
        };
        let may = remote_may_write(self.captured, self.input_on(), self.prod, plain);
        remote_copy(may, since.map(|t| t.elapsed())) == RemoteCopy::Write
    }

    /// The remote's clipboard changed without text coming with it. Whatever was held or remembered of it is void;
    /// text it says it holds is asked for under rule A3, otherwise "Copy remote text" asks.
    fn remote_news(&mut self, state: RemoteClip, cx: &mut Context<Self>) {
        self.last_sent = None;
        self.remote_echo = None;
        self.remote_held = None;
        self.remote_available = false;
        match state {
            // The answer to a button pull, or news after it, has no text: the pull ends and says so.
            RemoteClip::NoText => {
                if self.pull.take().is_some() {
                    self.notice = Some((PULL_UNANSWERED.into(), true));
                }
            }
            RemoteClip::TooLarge => {
                self.pull = None;
                self.notice = Some((REMOTE_TOO_LARGE.into(), true));
            }
            RemoteClip::Available if self.remote_writes() => {
                self.clip_request();
            }
            RemoteClip::Available => self.remote_available = true,
        }
        cx.notify();
    }

    /// Asks the helper for the remote's text; false if the session refused (no text available any more).
    fn clip_request(&mut self) -> bool {
        let Some(s) = &mut self.session else {
            return false;
        };
        if s.clip_request().is_err() {
            return false;
        }
        let _ = self.drain.unbounded_send(());
        true
    }

    /// "Copy remote text" with only the remote's word that it holds text: asks for it once, and says so if nothing
    /// comes within [`PULL_WINDOW`]. A local act that carries nothing to the remote: in view-only and PROD too.
    fn pull_remote(&mut self, cx: &mut Context<Self>) {
        self.remote_available = false;
        if self.clip_request() {
            let at = Instant::now();
            self.pull = Some(at);
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PULL_WINDOW).await;
                let _ = this.update(cx, |v, cx| {
                    if v.pull == Some(at) {
                        v.pull = None;
                        v.notice = Some((PULL_UNANSWERED.into(), true));
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn copy_remote(&mut self, text: RemoteText, cx: &mut Context<Self>) {
        self.remote_echo = Some(text.fingerprint());
        self.remote_held = None;
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.as_str().to_string()));
    }

    /// "Copy remote text": the held text goes on the clipboard, or the remote is asked for the text it holds (a
    /// local act: it works in view-only too).
    fn copy_held(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.remote_held.take() {
            self.copy_remote(t, cx);
            self.notice = Some(("Remote text is on your clipboard.".into(), false));
            cx.notify();
        } else if self.remote_available {
            self.pull_remote(cx);
        }
    }

    fn capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.input_on() && !self.captured {
            self.captured = true;
            self.keyboard.begin_capture();
            cx.notify();
        }
    }

    fn release_keyboard(&mut self, cx: &mut Context<Self>) {
        self.armed = None;
        self.marked = None;
        let out = self.keyboard.release_all();
        self.mouse.release_all();
        if matches!(self.phase, Phase::Connected) {
            self.send(&out);
            self.send(&[myxterm_vnc::proto::Command::ReleaseAll]);
        }
        if self.captured {
            self.captured = false;
            cx.notify();
        }
    }

    fn remote_point(&self, pos: gpui::Point<Pixels>) -> Option<(u16, u16)> {
        if !matches!(self.phase, Phase::Connected) || self.remote.0 == 0 {
            return None;
        }
        let b = self.bounds.get();
        let fit = Fit::new(
            f32::from(b.size.width),
            f32::from(b.size.height),
            self.remote.0,
            self.remote.1,
        );
        Some(fit.to_remote(f32::from(pos.x - b.origin.x), f32::from(pos.y - b.origin.y)))
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        if matches!(self.phase, Phase::Connected) || !self.focus.contains_focused(window, cx) {
            window.focus(&self.focus, cx);
        }
        let Some((x, y)) = self.remote_point(ev.position) else {
            return;
        };
        if !self.input_on() {
            return;
        }
        if !self.captured {
            // The first click takes the keyboard; it is also delivered.
            self.capture(window, cx);
        }
        if let Some(b) = vnc_button(ev.button) {
            let c = self.mouse.button(b, true, x, y);
            self.last_input = Some(Instant::now());
            self.send(&[c]);
        }
        cx.stop_propagation();
    }

    fn mouse_up(&mut self, ev: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.captured {
            return;
        }
        let (Some(b), Some((x, y))) = (vnc_button(ev.button), self.remote_point(ev.position))
        else {
            return;
        };
        let c = self.mouse.button(b, false, x, y);
        self.send(&[c]);
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, _: &mut Context<Self>) {
        // No hover moves before capture (VNC-UI-R4 M1): passing over a tab never moves the remote pointer.
        if !self.captured || !self.input_on() {
            return;
        }
        let Some((x, y)) = self.remote_point(ev.position) else {
            return;
        };
        let c = self.mouse.moved(x, y);
        self.send(&[c]);
    }

    fn scroll(&mut self, ev: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.captured || !self.input_on() || self.remote_point(ev.position).is_none() {
            return;
        }
        let out = match ev.delta {
            ScrollDelta::Pixels(p) => self.mouse.scroll(f32::from(p.x), f32::from(p.y), false),
            ScrollDelta::Lines(p) => self.mouse.scroll(p.x, p.y, true),
        };
        self.last_input = Some(Instant::now());
        self.send(&out);
        cx.stop_propagation();
    }

    /// Escape on a card that holds the server (or a hard stop) means Cancel / Disconnect (VNC-UI-R4).
    fn escape_cancels(&self) -> bool {
        match &self.phase {
            Phase::Connecting(_)
            | Phase::Unencrypted
            | Phase::Password(_)
            | Phase::Trust(_)
            | Phase::Changed { .. } => true,
            Phase::Ended { card, .. } => card.kind == CardKind::Downgrade,
            Phase::Start | Phase::Connected => false,
        }
    }

    fn key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        match &self.phase {
            Phase::Connected if !self.captured && key == "enter" && self.input_on() => {
                self.capture(window, cx);
                cx.stop_propagation();
            }
            Phase::Password(_) if key == "enter" && !self.on_card_button(window) => {
                self.submit_password(cx);
                cx.stop_propagation();
            }
            _ if key == "escape" && self.menu.is_some() => {
                self.menu = None;
                cx.notify();
                cx.stop_propagation();
            }
            _ if key == "escape" && self.escape_cancels() => {
                self.disconnect(cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    fn key_up(&mut self, ev: &KeyUpEvent, window: &mut Window, _: &mut Context<Self>) {
        if !self.captured
            || self.marked.is_some()
            || !self.input_on()
            || !self.focus.is_focused(window)
        {
            return;
        }
        let out = self
            .keyboard
            .key_up(&ev.keystroke.key, mods(&ev.keystroke.modifiers));
        self.send(&out);
    }

    fn modifiers_changed(
        &mut self,
        ev: &ModifiersChangedEvent,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.captured && self.input_on() {
            let out = self.keyboard.modifiers_changed(mods(&ev.modifiers));
            self.send(&out);
        }
    }

    fn takes_text(&self) -> bool {
        self.captured && self.input_on()
    }

    fn card_shown(&self) -> bool {
        !matches!(self.phase, Phase::Connected)
    }

    fn on_card_button(&self, window: &Window) -> bool {
        self.stops[..self.stop_count.get()]
            .iter()
            .any(|s| s.is_focused(window))
    }

    /// Whether the first-unencrypted card shows its "don't show this again" tick.
    fn tick_shown(&self) -> bool {
        !self.no_record && !self.prod
    }

    /// The card's Tab stops in visual order: the password card's fields or the first-unencrypted card's tick, then
    /// the buttons, then a Details toggle.
    fn card_stops(&self, cx: &App) -> Vec<FocusHandle> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Password(kind) => {
                if kind == CredentialKind::UserPassword {
                    out.push(self.user.read(cx).focus_handle(cx));
                }
                if self.saved_row().is_some() {
                    out.push(self.stops[USE_SAVED].clone());
                }
                if !self.using_saved() {
                    out.push(self.password.read(cx).focus_handle(cx));
                }
                if self.remember_tick_shown() {
                    out.push(self.stops[REMEMBER].clone());
                }
                // Dimmed (and skipped) until Remember is ticked.
                if self.plain_tick_shown() && self.remember {
                    out.push(self.stops[PLAIN].clone());
                }
            }
            Phase::Unencrypted if self.tick_shown() => out.push(self.stops[TICK].clone()),
            _ => {}
        }
        out.extend(self.stops[..self.stop_count.get()].iter().cloned());
        if matches!(
            &self.phase,
            Phase::Ended {
                detail: Some(_),
                ..
            }
        ) {
            out.push(self.stops[DETAILS].clone());
        }
        out
    }

    /// Tab and Shift+Tab stay on the shown card.
    fn tab_card(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let stops = self.card_stops(cx);
        if stops.is_empty() {
            return;
        }
        let at = stops.iter().position(|s| s.contains_focused(window, cx));
        let next = match (at, back) {
            (None, false) => 0,
            (None, true) => stops.len() - 1,
            (Some(i), false) => (i + 1) % stops.len(),
            (Some(i), true) => (i + stops.len() - 1) % stops.len(),
        };
        window.focus(&stops[next], cx);
    }

    fn tab_action(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.card_shown() && !matches!(self.phase, Phase::Connecting(_)) {
            self.tab_card(back, window, cx);
        } else {
            cx.propagate();
        }
    }

    fn card_key_capture(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        if matches!(self.phase, Phase::Password(_)) && k.key == "tab" && plain_tab(&k.modifiers) {
            self.tab_card(k.modifiers.shift, window, cx);
            cx.stop_propagation();
        }
    }

    /// The card's default focus (VNC-UI-R4, review VNC-VIEW-R1 B1): the password field (the user name only when it
    /// is empty); the pane while connecting (Escape cancels); else the first button, which is Cancel on the
    /// first-unencrypted and the trust card, so Enter never connects without TLS and never trusts.
    fn focus_first_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = match self.phase {
            // The saved password is the answer: Sign in, so one Enter signs in (PROD never signs in by itself).
            Phase::Password(_) if self.using_saved() && self.stop_count.get() > 0 => {
                Some(self.stops[0].clone())
            }
            Phase::Password(kind) => {
                let user_empty = self.user.read(cx).text().trim().is_empty();
                Some(if kind == CredentialKind::UserPassword && user_empty {
                    self.user.read(cx).focus_handle(cx)
                } else {
                    self.password.read(cx).focus_handle(cx)
                })
            }
            Phase::Connecting(_) | Phase::Connected => None,
            _ => (self.stop_count.get() > 0).then(|| self.stops[0].clone()),
        };
        match first {
            Some(s) => window.focus(&s, cx),
            None => window.focus(&self.focus, cx),
        }
    }

    /// The saved session's credential as the index names it (no keychain read).
    fn refresh_credential(&mut self) {
        self.credential = self
            .entry
            .credential
            .as_deref()
            .filter(|id| !id.is_empty())
            .and_then(|id| Some((id.to_string(), self.keys.label(id)?)));
    }

    /// The identity a remembered password of this attempt is scoped to: [`password_scope`] of the attempt's via,
    /// host and port, as the vault's grammar takes it. `None`: no Remember and no saved password on this route.
    /// Never shown, never logged.
    fn identity(&self) -> Option<String> {
        password_scope(self.via.as_deref(), &self.host, self.port)
            .filter(|s| myxterm_vault::valid_identity(s))
    }

    /// How this attempt's certificate was accepted, for the Remember table.
    fn cert_trust(&self) -> CertTrust {
        if !self.facts.auth.is_some_and(Auth::is_tls) || self.verified.is_none() {
            CertTrust::NoTls
        } else if !self.facts.pinned {
            CertTrust::System
        } else if self.narrowed.pinned {
            CertTrust::Pinned
        } else {
            CertTrust::Once
        }
    }

    /// The Remember row of this password question ([`policy::remember`]). A route without an identity offers
    /// nothing.
    fn remember_now(&self) -> Remember {
        let Some(auth) = self.facts.auth else {
            return Remember::NoPassword;
        };
        if self.identity().is_none() {
            return Remember::NoPassword;
        }
        policy::remember(self.path, auth, self.cert_trust(), self.prod, self.saved)
    }

    /// What this question does with the saved password ([`policy::saved_use`]). The identity is compared with the
    /// credential's record when it was read in this run; the vault compares it again when it releases.
    fn saved_use_now(&self) -> SavedUse {
        let Some((id, _)) = &self.credential else {
            return SavedUse::None;
        };
        let refused = crate::ssh_tab::is_rejected(id);
        let same = match (self.identity(), crate::vault_io::cached(id)) {
            (Some(mine), Some(c)) => c.identity() == Some(mine.as_str()),
            _ => true,
        };
        policy::saved_use(
            self.remember_offer,
            true,
            refused,
            same,
            self.prod,
            self.auto_sent == Some(self.attempt) || self.sent_saved == Some(self.attempt),
        )
    }

    /// The password question came (and isn't the restarted attempt's own answer): the saved password is sent by
    /// itself where [`policy::saved_use`] says so, else the card shows what it can do with it.
    fn ask_saved(&mut self, kind: CredentialKind, nonce: u64, cx: &mut Context<Self>) {
        self.saved_use = self.saved_use_now();
        self.saved_note = None;
        self.remember = myxterm_vault::remember::DEFAULT_TICKED;
        self.remember_plain = false;
        self.update_saved = false;
        self.use_saved = false;
        match self.saved_use {
            SavedUse::Auto { encrypted } => {
                self.auto_sent = Some(self.attempt);
                self.use_saved = true;
                self.send_saved(kind, nonce, encrypted, cx);
                return;
            }
            SavedUse::Ask { .. } => self.use_saved = true,
            SavedUse::Refused => {
                self.update_saved = myxterm_vault::remember::update_ticked(self.prod);
            }
            SavedUse::OtherIdentity => {
                self.saved_note = self
                    .credential
                    .as_ref()
                    .map(|(_, label)| other_identity_text(label));
            }
            SavedUse::None => {
                // "Trust once" on a route that never releases it (PROD without a tunnel to the server's machine).
                if matches!(self.remember_offer, Remember::TrustOnce { .. }) {
                    self.saved_note = self
                        .credential
                        .as_ref()
                        .map(|(_, label)| trust_once_text(label));
                }
            }
        }
        self.focus_card = true;
    }

    /// "Use the saved password" shows on this card: (its label, the release's `encrypted`).
    fn saved_row(&self) -> Option<(&str, bool)> {
        let encrypted = match self.saved_use {
            SavedUse::Auto { encrypted } | SavedUse::Ask { encrypted } => encrypted,
            SavedUse::None | SavedUse::Refused | SavedUse::OtherIdentity => return None,
        };
        Some((self.credential.as_ref()?.1.as_str(), encrypted))
    }

    /// The card answers with the saved password (its row shows and is ticked).
    fn using_saved(&self) -> bool {
        self.use_saved && self.saved_row().is_some()
    }

    /// The card shows a tick to store the typed password: Remember, or Update for a refused saved password.
    fn remember_tick_shown(&self) -> bool {
        if self.using_saved() || self.identity().is_none() {
            return false;
        }
        // Update writes only where Remember would: never after "Trust once", without a verdict or for PROD without
        // encryption; on an unencrypted route only into a credential known to carry "May be sent unencrypted" (the
        // vault checks the record again when it writes).
        if self.saved_use == SavedUse::Refused {
            let Some((id, _)) = &self.credential else {
                return false;
            };
            return match self.remember_offer {
                Remember::Offered { encrypted: true } => true,
                Remember::Offered { encrypted: false } => {
                    crate::vault_io::cached(id).is_some_and(|c| c.allow_unencrypted)
                }
                Remember::TrustOnce { .. }
                | Remember::Unverified
                | Remember::Unsaved
                | Remember::ProdUnencrypted
                | Remember::NoPassword => false,
            };
        }
        matches!(self.remember_offer, Remember::Offered { .. })
    }

    /// "May be sent unencrypted" shows under Remember.
    fn plain_tick_shown(&self) -> bool {
        self.remember_tick_shown()
            && self.saved_use != SavedUse::Refused
            && self.remember_offer == (Remember::Offered { encrypted: false })
    }

    /// Releases the saved password for this attempt's question off the UI thread, then sends it if the question is
    /// still this one ([`Self::saved_released`]).
    fn send_saved(
        &mut self,
        kind: CredentialKind,
        nonce: u64,
        encrypted: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some((id, label)), Some(identity)) = (self.credential.clone(), self.identity()) else {
            self.saved_failed(kind, "the saved password is gone".into(), cx);
            return;
        };
        let typed_user = (kind == CredentialKind::UserPassword)
            .then(|| self.user.read(cx).text().trim().to_string());
        let (keys, prod, attempt) = (self.keys.clone(), self.prod, self.attempt);
        self.phase = Phase::Connecting(Stage::Authenticating);
        self.focus_card = true;
        let read = cx.background_executor().spawn(async move {
            keys.with(false, |s| {
                s.release_identity(
                    &id,
                    &myxterm_vault::IdentityDestination {
                        identity: &identity,
                        encrypted,
                        prod,
                    },
                )
            })
        });
        self.vault_task = Some(cx.spawn(async move |this, cx| {
            let r = read.await;
            let _ = this.update(cx, |v, cx| {
                v.saved_released(attempt, nonce, kind, &label, r, typed_user, cx)
            });
        }));
        cx.notify();
    }

    /// The vault answered for attempt `attempt`'s question `nonce`. A release for an earlier attempt or question is
    /// wiped, never sent.
    #[allow(clippy::too_many_arguments)]
    fn saved_released(
        &mut self,
        attempt: u64,
        nonce: u64,
        kind: CredentialKind,
        label: &str,
        r: Result<myxterm_vault::Release, myxterm_vault::Error>,
        typed_user: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self.attempt != attempt
            || self.password_nonce != Some(nonce)
            || !matches!(self.phase, Phase::Connecting(Stage::Authenticating))
        {
            return;
        }
        self.vault_task = None;
        let rel = match r {
            Ok(rel) => rel,
            Err(e) => {
                let trust_once = matches!(self.remember_offer, Remember::TrustOnce { .. });
                let text = saved_error_text(&e, label, trust_once);
                if matches!(e, myxterm_vault::Error::Rejected(_)) {
                    // Refused in another tab meanwhile: type the new one.
                    self.phase = Phase::Password(kind);
                    self.saved_use = SavedUse::Refused;
                    self.use_saved = false;
                    self.update_saved = myxterm_vault::remember::update_ticked(self.prod);
                    self.focus_card = true;
                    cx.notify();
                    return;
                }
                self.saved_failed(kind, text, cx);
                return;
            }
        };
        let password = match std::str::from_utf8(rel.secret.expose()) {
            Ok(p) => zeroize::Zeroizing::new(p.to_string()),
            Err(_) => {
                return self.saved_failed(
                    kind,
                    "The saved password can't be used: it isn't valid text.".into(),
                    cx,
                );
            }
        };
        let Some(password) = Secret::new(password) else {
            return self.saved_failed(
                kind,
                "The saved password can't be used: it is too long.".into(),
                cx,
            );
        };
        let user = if kind == CredentialKind::UserPassword {
            let name = rel
                .username
                .clone()
                .filter(|u| !u.trim().is_empty())
                .or(typed_user.filter(|u| !u.is_empty()));
            match name.and_then(|u| Secret::new(zeroize::Zeroizing::new(u))) {
                Some(u) => Some(u),
                None => {
                    self.phase = Phase::Password(kind);
                    self.card_error = Some("Type the user name.".into());
                    self.focus_card = true;
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let Some(s) = &mut self.session else { return };
        match s.credentials(user, password) {
            Ok(()) => {
                self.sent_saved = Some(self.attempt);
                self.card_error = None;
                let _ = self.drain.unbounded_send(());
            }
            Err(v) => self.end(
                ended_card(
                    "VNC engine error",
                    format!("The password could not be sent ({}).", v.0),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
        }
        cx.notify();
    }

    /// The saved password wasn't sent: the card shows with `text`, and typing still works.
    fn saved_failed(&mut self, kind: CredentialKind, text: String, cx: &mut Context<Self>) {
        self.phase = Phase::Password(kind);
        self.saved_use = SavedUse::None;
        self.use_saved = false;
        self.saved_note = Some(text);
        self.focus_card = true;
        cx.notify();
    }

    /// The typed password, held for Remember or Update until this attempt's outcome: `None` when nothing is ticked
    /// (or the route can't keep one).
    fn hold(&self, password: &str, user: Option<&str>) -> Option<Hold> {
        if password.is_empty() || !self.remember_tick_shown() {
            return None;
        }
        let identity = self.identity()?;
        let Remember::Offered { encrypted } = self.remember_offer else {
            return None;
        };
        let secret = myxterm_vault::Secret::from_slice(password.as_bytes());
        if self.saved_use == SavedUse::Refused {
            let (id, label) = self.credential.as_ref()?;
            return self.update_saved.then(|| {
                Hold::Update(myxterm_vault::remember::HeldUpdate::new_identity(
                    id, label, &identity, secret, encrypted, self.prod,
                ))
            });
        }
        if !self.remember || (!encrypted && !self.remember_plain) {
            return None;
        }
        // The session's own credential for this identity is updated rather than doubled.
        let existing = (self.saved_use != SavedUse::OtherIdentity)
            .then(|| self.credential.clone())
            .flatten();
        Some(Hold::Remember(Remember_ {
            secret,
            user: user.map(str::to_string),
            identity,
            label: credential_label(&self.entry.name),
            encrypted,
            prod: self.prod,
            existing,
        }))
    }

    /// The attempt reached the desktop: the password held for it is stored now (off the UI thread), then assigned
    /// to the session by the workspace. Never retried. The write finishes even if the tab closes meanwhile; a new
    /// credential nobody was told about is then removed again, so none is left unassigned.
    fn store_held(&mut self, cx: &mut Context<Self>) {
        let Some((attempt, hold)) = self.held.take() else {
            return;
        };
        if attempt != self.attempt {
            return;
        }
        let keys = self.keys.clone();
        let write = cx.background_executor().spawn({
            let keys = keys.clone();
            async move {
                keys.with(true, |s| hold.store(s))
                    .map_err(|e| e.to_string())
            }
        });
        cx.spawn(async move |this, cx| {
            let stored = write.await;
            if let Ok(st) = &stored
                && st.updated
            {
                // The new secret may be released again, by every session using it.
                crate::ssh_tab::clear_rejected(&st.id);
            }
            let shown = this.update(cx, |v, cx| v.held_stored(stored.clone(), cx));
            let Ok(st) = stored else { return };
            // Tab gone before the session was told: the new credential goes (nobody uses it) and the old one stays.
            // Told: the old one it replaces goes if no other saved session uses it.
            let gone = match (shown.is_ok(), st.updated) {
                (false, false) => Some(st.id),
                (true, false) => st
                    .replaces
                    .filter(|old| crate::vault_io::sessions_using(old) <= 1),
                (_, true) => None,
            };
            if let Some(id) = gone {
                cx.background_executor()
                    .spawn(async move {
                        if keys.with(true, |s| s.delete(&id)).is_ok() {
                            crate::vault_io::forget_details(&id);
                        }
                    })
                    .await;
            }
        })
        .detach();
    }

    fn held_stored(&mut self, stored: Result<Stored, String>, cx: &mut Context<Self>) {
        let store = crate::credentials_view::store_name();
        let updated = stored.as_ref().is_ok_and(|st| st.updated);
        let saved = stored.map(|st| (st.id, st.label));
        if updated {
            self.notice = Some(myxterm_vault::remember::update_notice(&saved, store));
            cx.notify();
            return;
        }
        self.notice = Some(myxterm_vault::remember::notice(&saved, store));
        if let Ok((id, label)) = saved {
            self.credential = Some((id.clone(), label));
            self.entry.credential = Some(id.clone());
            cx.emit(VncEvent::AssignCredential {
                session: self.entry.id.clone(),
                credential: id,
            });
        }
        cx.notify();
    }

    /// "Forget saved password" on the ended card: the workspace removes it (no other session uses it) or only
    /// unassigns it from this session, then calls [`Self::forgot`].
    fn forget_saved(&mut self, cx: &mut Context<Self>) {
        if let Some((id, label)) = self.credential.clone() {
            cx.emit(VncEvent::ForgetSavedPassword {
                session: self.entry.id.clone(),
                credential: id,
                label,
            });
        }
    }

    /// What happened to the saved password: `unassigned` (the session no longer uses it, even if the OS store kept
    /// the record) or nothing changed; `warn`: the sentence reports a failure.
    pub(crate) fn forgot(
        &mut self,
        text: String,
        unassigned: bool,
        warn: bool,
        cx: &mut Context<Self>,
    ) {
        if unassigned {
            self.credential = None;
            self.entry.credential = None;
        }
        if let Phase::Ended { card, .. } = &mut self.phase {
            card.body = text;
            if self.credential.is_none() {
                card.buttons.retain(|b| *b != Button::ForgetSavedPassword);
            }
            self.focus_card = true;
        } else {
            self.notice = Some((text, warn));
        }
        cx.notify();
    }

    /// Tests: saved passwords in `store` (never the OS keychain), and whether the session is saved.
    #[cfg(test)]
    pub(crate) fn set_keys_for_test(
        &mut self,
        store: Arc<std::sync::Mutex<crate::credentials_view::Store>>,
        saved: bool,
    ) {
        self.keys = Keys::Test(store);
        self.saved = saved;
        self.refresh_credential();
    }

    fn upload(&mut self) {
        let Some(s) = &self.session else { return };
        let tiles = &mut self.tiles;
        let retired = &mut self.retired;
        let generation = &mut self.generation;
        s.with_framebuffer(|fb| tiles::upload(fb, tiles, retired, generation));
    }

    #[cfg(test)]
    pub(crate) fn ended_for_test(&mut self, card: Card, cx: &mut Context<Self>) {
        self.end(card, Some("text from the server".into()), cx);
    }

    #[cfg(test)]
    pub(crate) fn add_tile_for_test(
        &mut self,
        fb: &myxterm_remote_display::Framebuffer,
        rect: Rect,
    ) {
        let image = tile_image(fb, rect).expect("tile");
        self.tiles.push(Tile { rect, image });
    }
}

fn vnc_button(b: MouseButton) -> Option<u8> {
    match b {
        MouseButton::Left => Some(mouse_button::LEFT),
        MouseButton::Middle => Some(mouse_button::MIDDLE),
        MouseButton::Right => Some(mouse_button::RIGHT),
        _ => None,
    }
}

fn ended_card(title: &str, body: impl Into<String>, buttons: &[Button]) -> Card {
    Card {
        kind: CardKind::Ended,
        title: title.into(),
        body: body.into(),
        buttons: buttons.to_vec(),
    }
}

/// A typed password held for "Remember this password" or "Update the saved password" until its attempt's outcome.
/// Zeroized on drop; `Debug` shows neither the secret nor the identity.
#[derive(Debug)]
enum Hold {
    Remember(Remember_),
    Update(myxterm_vault::remember::HeldUpdate),
}

/// "Remember this password": the session's own credential of this identity (`existing`) gets the new secret where
/// the vault allows it on this channel; otherwise a new credential is stored, and an `existing` one of the same
/// identity (saved without "May be sent unencrypted") is removed once the session uses the new one, unless another
/// saved session uses it.
struct Remember_ {
    secret: myxterm_vault::Secret,
    user: Option<String>,
    identity: String,
    label: String,
    encrypted: bool,
    prod: bool,
    existing: Option<(String, String)>,
}

impl std::fmt::Debug for Remember_ {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Remember")
            .field("label", &self.label)
            .field("encrypted", &self.encrypted)
            .field("prod", &self.prod)
            .field("existing", &self.existing.as_ref().map(|(id, _)| id))
            .finish_non_exhaustive()
    }
}

/// What a held password became: credential `id` (`label`), updated in place or stored new (`replaces`: the
/// session's credential of the same identity it supersedes, removed once the session uses the new one).
#[derive(Clone, Debug)]
struct Stored {
    id: String,
    label: String,
    updated: bool,
    replaces: Option<String>,
}

impl Hold {
    /// Writes it (on the vault thread, the store opened with this run's rejected marks). Consumes and wipes it.
    fn store(self, s: &mut crate::credentials_view::Store) -> Result<Stored, myxterm_vault::Error> {
        use myxterm_vault::Error;
        let r = match self {
            Hold::Update(u) => {
                let (id, label) = u.store(s)?;
                return Ok(Stored {
                    id,
                    label,
                    updated: true,
                    replaces: None,
                });
            }
            Hold::Remember(r) => r,
        };
        let mut replaced = None;
        if let Some((old, _)) = &r.existing {
            match myxterm_vault::remember::replace_identity_password(
                s,
                old,
                &r.identity,
                &r.secret,
                r.encrypted,
                r.prod,
            ) {
                Ok(label) => {
                    return Ok(Stored {
                        id: old.clone(),
                        label,
                        updated: true,
                        replaces: None,
                    });
                }
                // Saved without "May be sent unencrypted": a new one with the flag replaces it.
                Err(Error::Unencrypted { .. }) => replaced = Some(old.clone()),
                // Gone, or another server's: a new one; the old one stays for whoever else uses it.
                Err(Error::NotThisIdentity { .. } | Error::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let (id, label) = myxterm_vault::remember::Held::new_identity(
            myxterm_vault::Secret::from_slice(r.secret.expose()),
            r.user.as_deref(),
            &r.identity,
            &r.label,
            !r.encrypted,
        )
        .store(s)?;
        if let Ok(c) = s.details(&id) {
            crate::vault_io::remember_details(&c);
        }
        Ok(Stored {
            id,
            label,
            updated: false,
            replaces: replaced,
        })
    }
}

/// Where the view reads and writes saved passwords: the app's vault (the OS keychain), or (tests) a store in memory.
#[derive(Clone)]
enum Keys {
    App,
    #[cfg(test)]
    Test(Arc<std::sync::Mutex<crate::credentials_view::Store>>),
}

impl Keys {
    /// A credential's label from the index (no keychain read).
    fn label(&self, id: &str) -> Option<String> {
        match self {
            Keys::App => crate::credentials_view::open_store()
                .ok()?
                .get(id)
                .map(|r| r.label.clone()),
            #[cfg(test)]
            Keys::Test(s) => s
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(id)
                .map(|r| r.label.clone()),
        }
    }

    /// Runs `f` on the store with this run's rejected marks applied; a write is serialized with every other
    /// credential write. Blocks on the OS store: never on the UI thread.
    fn with<R>(
        &self,
        write: bool,
        f: impl FnOnce(&mut crate::credentials_view::Store) -> Result<R, myxterm_vault::Error>,
    ) -> Result<R, myxterm_vault::Error> {
        let _one_at_a_time = write.then(crate::vault_io::write_lock);
        match self {
            Keys::App => {
                let mut s = crate::credentials_view::open_store()
                    .map_err(myxterm_vault::Error::Unavailable)?;
                crate::ssh_tab::apply_rejected(&mut s);
                f(&mut s)
            }
            #[cfg(test)]
            Keys::Test(m) => {
                let mut s = m.lock().unwrap_or_else(|p| p.into_inner());
                crate::ssh_tab::apply_rejected(&mut s);
                f(&mut s)
            }
        }
    }
}

/// The label of a remembered VNC password: "VNC <session>", without doubling a name that already starts with "VNC".
pub(crate) fn credential_label(session_name: &str) -> String {
    let name = session_name.trim();
    let named = name.get(..3).is_some_and(|p| p.eq_ignore_ascii_case("vnc"))
        && name[3..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
    let label = if named {
        name.to_string()
    } else {
        format!("VNC {name}")
    };
    label.chars().filter(|c| !c.is_control()).take(80).collect()
}

/// The card's note when the saved password belongs to another address or tunnel (the session was edited).
fn other_identity_text(label: &str) -> String {
    format!(
        "The saved password \u{201c}{label}\u{201d} belongs to another address or tunnel, so it isn't used."
    )
}

/// The card's note when "Trust once" accepted the certificate and the route doesn't release the saved password.
fn trust_once_text(label: &str) -> String {
    format!(
        "The saved password \u{201c}{label}\u{201d} isn't used: the certificate is trusted for this connection only."
    )
}

/// The card's note when the vault didn't release the saved password (`trust_once`: the certificate was accepted for
/// this connection only). Never names the hosts.
fn saved_error_text(e: &myxterm_vault::Error, label: &str, trust_once: bool) -> String {
    use myxterm_vault::Error;
    match e {
        Error::NotThisIdentity { .. } => other_identity_text(label),
        Error::Unencrypted { .. } if trust_once => trust_once_text(label),
        Error::Unencrypted { prod: true, .. } => {
            "The saved password can't be used: PROD never sends it over an unencrypted connection.".into()
        }
        Error::Unencrypted { prod: false, .. } => {
            "The saved password can't be used: it was saved without \u{201c}May be sent unencrypted\u{201d}, and \
             this connection isn't encrypted."
                .into()
        }
        e => {
            let reason = e.to_string();
            format!(
                "The saved password can't be used: {}.",
                reason.trim().trim_end_matches('.')
            )
        }
    }
}

/// "Forget saved password" when this session stopped using it but the OS store kept the record.
pub(crate) fn not_removed_text(label: &str, store: &str, why: &str) -> String {
    format!(
        "This session no longer uses the saved password \u{201c}{label}\u{201d}, but it couldn't be removed from the {store} ({}). Remove it on the Credentials page.",
        why.trim().trim_end_matches('.')
    )
}

/// What "Forget saved password" did: removed it from the OS store (`others` 0) or stopped this session using it.
pub(crate) fn forgot_text(label: &str, others: usize, store: &str) -> String {
    match others {
        0 => format!("The saved password \u{201c}{label}\u{201d} was removed from the {store}."),
        1 => format!(
            "The saved password \u{201c}{label}\u{201d} is no longer used by this session (1 other session still uses it)."
        ),
        n => format!(
            "The saved password \u{201c}{label}\u{201d} is no longer used by this session ({n} other sessions still use it)."
        ),
    }
}

/// "Forget saved password": saved session `session` stops using `credential` (one update of the sessions file, which
/// never holds a secret). Returns how many other saved sessions still use it: with none, the caller removes it from
/// the OS store.
pub(crate) fn unassign_credential(
    store: &mut myxterm_sessions::Store,
    session: &str,
    credential: &str,
) -> Result<usize, String> {
    let others =
        crate::workspace::credential_usage_of(store.entries().iter().filter(|e| e.id != session))
            .get(credential)
            .copied()
            .unwrap_or(0);
    let mut e = store
        .get(session)
        .cloned()
        .ok_or_else(|| "the session no longer exists".to_string())?;
    if e.credential.as_deref() == Some(credential) {
        e.credential = None;
        store.update(e).map_err(|e| e.to_string())?;
    }
    Ok(others)
}

/// A card button's label and look. Disconnect on a downgrade stop is the only, and so the primary, way on.
/// A retry after the session's route was edited (review VNC-TUNNEL-GATE B6).
fn route_changed_card() -> Card {
    ended_card(
        "The session was changed",
        "Its route changed while this card was open, so nothing was sent. Reconnect to use the new route.",
        &[Button::Reconnect, Button::Close],
    )
}

/// The VNC engine is not next to the app.
fn engine_missing_card() -> Card {
    ended_card(
        "VNC engine missing",
        format!(
            "MyXterm's VNC engine ({}) isn't installed next to the app.",
            myxterm_vnc::ENGINE_NAME
        ),
        &[Button::SystemClient, Button::Close],
    )
}

/// Characters of the via name on the strip plate: the name is cut, never the words around it (review VNC-TUNNEL-R1
/// §5).
const VIA_PLATE_CHARS: usize = 24;

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n - 1).collect::<String>() + "\u{2026}"
    } else {
        s.to_string()
    }
}

/// The card for ssh's failed end before any server byte (review VNC-TUNNEL-R2 S3).
fn tunnel_end(f: SshFailure, status: Option<i32>) -> TunnelEnd {
    match f {
        SshFailure::HostKeyUnknown => TunnelEnd::HostKeyUnknown,
        SshFailure::HostKeyChanged => TunnelEnd::HostKeyChanged,
        SshFailure::AuthFailed => TunnelEnd::AuthFailed,
        SshFailure::ForwardClosed => TunnelEnd::ForwardClosed,
        SshFailure::Unreachable(u) => TunnelEnd::SshUnreachable(match u {
            Unreachable::NotFound => SshReach::NotFound,
            Unreachable::Refused => SshReach::Refused,
            Unreachable::TimedOut => SshReach::TimedOut,
            Unreachable::NoRoute => SshReach::NoRoute,
            Unreachable::NoReason => SshReach::NoReason,
        }),
        SshFailure::RefusedOptions => TunnelEnd::SshRefusedOptions,
        SshFailure::Other => TunnelEnd::Other(status),
    }
}

fn button_face(b: Button) -> (&'static str, ButtonKind) {
    match b {
        Button::Disconnect => ("Disconnect", ButtonKind::Secondary),
        Button::Close => ("Close", ButtonKind::Secondary),
        Button::Reconnect => ("Reconnect", ButtonKind::Secondary),
        Button::ReconnectLarger => (
            "Reconnect once with the larger limit",
            ButtonKind::Secondary,
        ),
        Button::EditSession => ("Edit session\u{2026}", ButtonKind::Secondary),
        Button::SystemClient => ("Open in system VNC app", ButtonKind::Ghost),
        Button::OpenSshSession => ("Open SSH session", ButtonKind::Secondary),
        Button::ConnectWithoutTls => ("Connect without TLS\u{2026}", ButtonKind::Ghost),
        Button::ForgetSavedPassword => ("Forget saved password", ButtonKind::Secondary),
    }
}

fn checkbox(
    id: &'static str,
    focus: &FocusHandle,
    on: bool,
    text: String,
    toggle: impl Fn(&mut VncView, &mut Context<VncView>) + 'static,
    cx: &mut Context<VncView>,
) -> gpui::AnyElement {
    checkbox_when(true, id, focus, on, text, toggle, cx)
}

/// [`checkbox`] that only toggles while `enabled` (drawn dimmed otherwise).
fn checkbox_when(
    enabled: bool,
    id: &'static str,
    focus: &FocusHandle,
    on: bool,
    text: String,
    toggle: impl Fn(&mut VncView, &mut Context<VncView>) + 'static,
    cx: &mut Context<VncView>,
) -> gpui::AnyElement {
    crate::workspace::focusable(div().id(id))
        .track_focus(focus)
        .role(Role::CheckBox)
        .aria_label(text.clone())
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .flex()
        .items_center()
        .gap_2()
        .min_h(px(24.0))
        .px_1()
        .rounded(px(size::R_SM))
        .cursor_pointer()
        .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
            if let ClickEvent::Keyboard(k) = ev
                && k.button == KeyboardButton::Enter
            {
                return;
            }
            if enabled {
                toggle(this, cx);
                cx.notify();
            }
        }))
        .child(
            div()
                .size(px(16.0))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(size::R_SM))
                .when(!on, |d| {
                    d.bg(c(color::APP))
                        .border_1()
                        .border_color(c(color::CONTROL_BORDER))
                })
                .when(on, |d| {
                    d.bg(c(color::ACCENT_FILL)).child(crate::assets::icon(
                        "check",
                        12.0,
                        color::ON_ACCENT,
                    ))
                }),
        )
        .child(
            div()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(if enabled {
                    color::TEXT
                } else {
                    color::TEXT_TERTIARY
                }))
                .child(text),
        )
        .into_any_element()
}

impl VncView {
    /// One card button in Tab order slot `i`.
    fn card_button(
        &self,
        i: usize,
        label: &'static str,
        kind: ButtonKind,
        on: impl Fn(&mut VncView, &mut Window, &mut Context<VncView>) + 'static,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        Workspace::button_kind(("vnc-card-button", i), "", label, kind)
            .track_focus(&self.stops[i])
            .on_click(cx.listener(move |this, _, window, cx| on(this, window, cx)))
            .into_any_element()
    }

    fn buttons_row(&self, buttons: Vec<gpui::AnyElement>) -> gpui::Div {
        self.stop_count.set(buttons.len());
        div().flex().flex_wrap().gap_2().children(buttons)
    }

    fn policy_card(&self, card: &Card, detail: Option<&str>, cx: &mut Context<Self>) -> gpui::Div {
        let col = match card.kind {
            CardKind::Downgrade | CardKind::Policy => color::WARN,
            CardKind::Ended => color::TEXT_SECONDARY,
        };
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(card.body.clone(), col));
        if let Some(d) = detail {
            let open = self.details_open;
            body = body
                .child(
                    crate::workspace::focusable(div().id("vnc-details"))
                        .track_focus(&self.stops[DETAILS])
                        .role(Role::Button)
                        .aria_label(if open { "Hide details" } else { "Details" })
                        .aria_expanded(open)
                        .rounded(px(size::R_SM))
                        .cursor_pointer()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_SECONDARY))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.details_open = !this.details_open;
                            cx.notify();
                        }))
                        .child(if open {
                            "\u{25be} Details"
                        } else {
                            "\u{25b8} Details"
                        }),
                )
                .when(open, |b| {
                    b.child(chrome::note(
                        if self.detail_from_ssh {
                            format!("{}:", policy::SSH_DETAILS_LABEL)
                        } else {
                            "Text from the server:".to_string()
                        },
                        color::TEXT_TERTIARY,
                    ))
                    .child(
                        chrome::note(d.to_string(), color::TEXT_TERTIARY)
                            .font_family(theme::MONO_FONT),
                    )
                });
        }
        let buttons = card_buttons(self.prod, card)
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let (label, kind) = button_face(b);
                self.card_button(
                    i,
                    label,
                    kind,
                    move |this, window, cx| this.press(b, window, cx),
                    cx,
                )
            })
            .collect();
        chrome::card_frame(
            self.prod,
            card.title.clone(),
            body.child(self.buttons_row(buttons)),
        )
    }

    fn start_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let armed = self.is_armed(Armed::Connect);
        let (title, text) = if self.prod {
            (
                format!("Connect to PROD {}?", self.address()),
                "PROD: MyXterm connects only with TLS, and the desktop opens view-only.",
            )
        } else {
            (format!("Connect to {}?", self.address()), "")
        };
        let label = if armed {
            "Press again to connect"
        } else {
            "Connect"
        };
        let kind = if self.prod {
            ButtonKind::Danger
        } else {
            ButtonKind::Primary
        };
        let buttons = vec![
            self.card_button(
                0,
                label,
                kind,
                |this, window, cx| this.start_pressed(window, cx),
                cx,
            ),
            self.card_button(
                1,
                "Close",
                ButtonKind::Secondary,
                |_, _, cx| cx.emit(VncEvent::Close),
                cx,
            ),
        ];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!text.is_empty(), |d| {
                d.child(chrome::note(text, color::TEXT_SECONDARY))
            })
            .when(armed, |d| {
                d.child(chrome::note(
                    "Press Connect again within 5 seconds to connect to this PROD host.",
                    color::WARN,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, title, body)
    }

    fn connecting_card(&self, s: Stage, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = vec![self.card_button(
            0,
            "Cancel",
            ButtonKind::Secondary,
            |this, _, cx| this.disconnect(cx),
            cx,
        )];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                match &self.names {
                    Some(n) if self.tunnel_opening() => {
                        format!(
                            "Opening the SSH tunnel through \u{201c}{}\u{201d}\u{2026}",
                            n.via
                        )
                    }
                    _ => format!("{} {}", self.address(), stage_text(s)),
                },
                color::TEXT_SECONDARY,
            ))
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, "Connecting".into(), body)
    }

    fn waiting_line(&self) -> Option<gpui::Div> {
        self.stopped_waiting.map(|_| {
            chrome::note(
                "The server stopped waiting for your answer. Answering starts a new connection.",
                color::TEXT_TERTIARY,
            )
        })
    }

    fn note_line(&self) -> Option<gpui::Div> {
        self.card_note.map(|n| chrome::note(n, color::WARN))
    }

    fn unencrypted_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let f = self.facts;
        let choice = match f.chosen {
            Some(security::NONE) => "no password",
            Some(security::VNC_AUTH) => "VNC password",
            _ => "no TLS",
        };
        let buttons = vec![
            self.card_button(
                0,
                "Cancel",
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                "Connect unencrypted",
                ButtonKind::Ghost,
                |this, _, cx| this.submit_unencrypted(cx),
                cx,
            ),
        ];
        let tick_focus = self.stops[TICK].clone();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                format!(
                    "{} offers no TLS. The screen and everything you type, passwords typed into the remote desktop \
                     included, cross the network readable.",
                    self.address()
                ),
                color::ERROR,
            ))
            .when(f.chosen == Some(security::VNC_AUTH), |d| {
                d.child(chrome::note(
                    "The VNC password itself is not sent, only a weak (DES) proof of it that can be attacked \
                     offline.",
                    color::TEXT_SECONDARY,
                ))
            })
            .child(chrome::note(
                format!("RFB 3.{} \u{00b7} {choice} \u{00b7} nothing was sent yet.", f.minor),
                color::TEXT_TERTIARY,
            ))
            .when(self.tick_shown(), |d| {
                d.child(checkbox(
                    "vnc-plain-ok",
                    &tick_focus,
                    self.plain_ok,
                    format!("Don't show this again for {}", self.address()),
                    |this, _| this.plain_ok = !this.plain_ok,
                    cx,
                ))
            })
            .children(self.note_line())
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, "This connection is not encrypted".into(), body)
    }

    /// The password card's line on how the answer travels (VNC-UI-R4 wording).
    fn transport_line(&self) -> Option<gpui::Div> {
        let (text, col) = match self.facts.auth? {
            // Review VNC-TUNNEL-R1 §5: the card states the transport.
            Auth::VncAuth if matches!(self.path, Path::TunnelLoopback | Path::TunnelSameHost) => (
                "Only a weak (DES) proof of the password is sent through the SSH tunnel.".to_string(),
                color::TEXT_SECONDARY,
            ),
            Auth::VncAuth if self.path == Path::TunnelOnward => (
                format!(
                    "Only a weak (DES) proof of the password is sent through the SSH tunnel to \u{201c}{}\u{201d}, \
                     then unencrypted to {}; the session after it is readable on that network.",
                    self.names.as_ref().map_or("", |n| n.via.as_str()),
                    self.address()
                ),
                color::ERROR,
            ),
            Auth::VncAuth => (
                "Not encrypted. Only a weak (DES) proof of the password is sent; the session after it is readable \
                 on the network."
                    .to_string(),
                color::ERROR,
            ),
            Auth::X509Vnc => (
                format!(
                    "Inside TLS (certificate {}\u{2026}, {}).",
                    self.verified
                        .map(|v| short_fingerprint(&v))
                        .unwrap_or_default(),
                    if self.facts.pinned && self.narrowed.pinned {
                        "pinned"
                    } else if self.facts.pinned {
                        // "Trust once": this attempt only accepts it; nothing was saved.
                        "trusted for this connection"
                    } else {
                        "trusted by this computer"
                    }
                ),
                color::TEXT_SECONDARY,
            ),
            Auth::X509Plain => (
                "User name and password go to the server inside TLS. The server receives the password itself."
                    .to_string(),
                color::TEXT_SECONDARY,
            ),
            Auth::None | Auth::X509None => return None,
        };
        Some(chrome::note(text, col))
    }

    fn password_card(&self, kind: CredentialKind, cx: &mut Context<Self>) -> gpui::Div {
        let using_saved = self.using_saved();
        // VNC passwords (also inside TLS, X509Vnc) count 8 bytes: said once the field holds more.
        let long = !using_saved
            && matches!(self.facts.auth, Some(Auth::VncAuth | Auth::X509Vnc))
            && self.password.read(cx).byte_count() > 8;
        let buttons = vec![
            self.card_button(
                0,
                "Sign in",
                ButtonKind::Primary,
                |this, _, cx| this.submit_password(cx),
                cx,
            ),
            self.card_button(
                1,
                "Cancel",
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
        ];
        let mut body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(kind == CredentialKind::UserPassword, |d| {
                d.child(self.user.clone())
            });
        if self.saved_use == SavedUse::Refused {
            let who = if kind == CredentialKind::UserPassword {
                self.user.read(cx).text()
            } else {
                String::new()
            };
            body = body.child(chrome::note(
                myxterm_vault::remember::refused_text(&who),
                color::WARN,
            ));
        }
        if let Some(n) = &self.saved_note {
            body = body.child(chrome::note(n.clone(), color::WARN));
        }
        if let Some((label, _)) = self.saved_row() {
            body = body.child(checkbox(
                "vnc-use-saved",
                &self.stops[USE_SAVED],
                self.use_saved,
                format!("Use the saved password \u{201c}{label}\u{201d}"),
                |this, _| this.use_saved = !this.use_saved,
                cx,
            ));
        }
        if using_saved {
            // As on the RDP card: the field says how to type a password instead, and a click there is the way.
            body = body.child(
                div()
                    .id("vnc-password-saved")
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .rounded(px(size::R_MD))
                    .border_1()
                    .border_color(c(color::CONTROL_BORDER))
                    .bg(c(color::APP))
                    .cursor_pointer()
                    .text_size(px(size::UI_SECONDARY))
                    .text_color(c(color::TEXT_TERTIARY))
                    .child(crate::rdp_view::SAVED_PASSWORD_HINT)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.use_saved = false;
                            let h = this.password.read(cx).focus_handle(cx);
                            window.focus(&h, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ),
            );
        } else {
            body = body.child(self.password.clone()).when(long, |d| {
                d.child(chrome::note(
                    "VNC passwords use only the first 8 bytes; the rest is ignored.",
                    color::TEXT_TERTIARY,
                ))
            });
        }
        body = body.children(self.transport_line());
        body = self.remember_rows(body, cx);
        let body = body
            .children(self.note_line())
            .when_some(self.card_error.clone(), |d, e| {
                d.child(chrome::note(e, color::ERROR))
            })
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, format!("Sign in to {}", self.address()), body)
    }

    /// The password card's Remember part (ADR-0014 point 9): the tick (or Update for a refused saved password), on
    /// an unencrypted route the second tick and the warning, or why nothing is remembered here.
    fn remember_rows(&self, body: gpui::Div, cx: &mut Context<Self>) -> gpui::Div {
        if self.using_saved() {
            return body;
        }
        let store = crate::credentials_view::store_name();
        if self.saved_use == SavedUse::Refused {
            return match &self.credential {
                Some((_, label)) if self.remember_tick_shown() => body.child(checkbox(
                    "vnc-update-saved",
                    &self.stops[REMEMBER],
                    self.update_saved,
                    format!(
                        "Update the saved password \u{201c}{label}\u{201d} in the {store} (after a successful sign-in)"
                    ),
                    |this, _| this.update_saved = !this.update_saved,
                    cx,
                )),
                _ => body,
            };
        }
        if self.identity().is_none() {
            return body;
        }
        let vault_text =
            |channel, saved, prod| match myxterm_vault::remember::offer(channel, saved, prod) {
                myxterm_vault::remember::Offer::NotOffered(why) => why,
                myxterm_vault::remember::Offer::Offered { .. } => "",
            };
        use myxterm_vault::remember::Channel;
        match self.remember_offer {
            Remember::Offered { encrypted } => {
                let body = body.child(checkbox(
                    "vnc-remember",
                    &self.stops[REMEMBER],
                    self.remember,
                    format!("Remember this password in the {store} (after a successful sign-in)"),
                    |this, _| {
                        this.remember = !this.remember;
                        if !this.remember {
                            this.remember_plain = false;
                        }
                    },
                    cx,
                ));
                if encrypted {
                    let tunnel_only = !self.facts.auth.is_some_and(Auth::is_tls)
                        && matches!(self.path, Path::TunnelLoopback | Path::TunnelSameHost);
                    return body.when(tunnel_only, |d| {
                        d.child(chrome::note(
                            format!(
                                "Used only through the SSH tunnel to \u{201c}{}\u{201d}.",
                                self.names.as_ref().map_or("", |n| n.via.as_str())
                            ),
                            color::TEXT_SECONDARY,
                        ))
                    });
                }
                let warning = if self.path == Path::TunnelOnward {
                    format!(
                        "After the SSH tunnel to \u{201c}{}\u{201d} the connection to {} isn't encrypted and the \
                         server isn't verified. Whoever answers there gets a weak (DES) proof of the password, enough \
                         to work it out. Remembered, it is sent each time without asking.",
                        self.names.as_ref().map_or("", |n| n.via.as_str()),
                        self.address()
                    )
                } else {
                    format!(
                        "This connection isn't encrypted and the server isn't verified. Whoever answers at {} gets \
                         a weak (DES) proof of the password, enough to work it out. Remembered, it is sent each time \
                         without asking.",
                        self.address()
                    )
                };
                body.child(checkbox_when(
                    self.remember,
                    "vnc-remember-plain",
                    &self.stops[PLAIN],
                    self.remember_plain,
                    "May be sent unencrypted".into(),
                    |this, _| this.remember_plain = !this.remember_plain,
                    cx,
                ))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap_2()
                        .child(crate::assets::icon("warning", 14.0, color::WARN))
                        .child(chrome::note(warning, color::WARN)),
                )
            }
            Remember::TrustOnce { .. } => body.child(chrome::note(
                "The certificate is trusted for this connection only, so the password isn't remembered.",
                color::TEXT_TERTIARY,
            )),
            Remember::Unverified => body.child(chrome::note(
                vault_text(Channel::Unverified, true, false),
                color::TEXT_TERTIARY,
            )),
            Remember::Unsaved => body.child(chrome::note(
                vault_text(Channel::Authenticated, false, false),
                color::TEXT_TERTIARY,
            )),
            Remember::ProdUnencrypted => body.child(chrome::note(
                vault_text(Channel::Unencrypted, true, true),
                color::TEXT_TERTIARY,
            )),
            Remember::NoPassword => body,
        }
    }

    fn trust_card(&self, info: &CertInfo, cx: &mut Context<Self>) -> gpui::Div {
        // Cancel first and focused (review VNC-VIEW-R1 B1): Enter never trusts.
        let buttons = vec![
            self.card_button(
                0,
                "Cancel",
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                "Trust once",
                ButtonKind::Secondary,
                |this, window, cx| this.trust(false, window, cx),
                cx,
            ),
            self.card_button(
                2,
                "Always trust for this host and port",
                ButtonKind::Secondary,
                |this, window, cx| this.trust(true, window, cx),
                cx,
            ),
        ];
        let plain_password = self.facts.auth == Some(Auth::X509Plain);
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                format!(
                    "This computer doesn't trust the certificate {} presented. Nothing was sent.",
                    self.address()
                ),
                color::TEXT_SECONDARY,
            ))
            .child(crate::rdp_view::RdpView::cert_lines(info))
            .child(chrome::note(
                format!(
                    "If you trust it, MyXterm connects again and only accepts this certificate: once, or from now on \
                     for this host and port.{} Compare the fingerprint with the one its administrator sees.",
                    if plain_password {
                        " The server receives the password itself."
                    } else {
                        ""
                    }
                ),
                color::WARN,
            ))
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, "Untrusted certificate".into(), body)
    }

    fn changed_card(
        &self,
        pinned: &[u8; 32],
        presented: &CertInfo,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let buttons = vec![self.card_button(
            0,
            "Disconnect",
            ButtonKind::Secondary,
            |this, _, cx| this.disconnect(cx),
            cx,
        )];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                format!(
                    "{} presented a different certificate from the one you trusted. Someone may be \
                     intercepting the connection. Nothing was sent.",
                    self.address()
                ),
                color::ERROR,
            ))
            .child(
                chrome::note(
                    format!("Trusted: {}", myxterm_tlstrust::fingerprint_hex(pinned)),
                    color::TEXT_TERTIARY,
                )
                .font_family(theme::MONO_FONT),
            )
            .child(crate::rdp_view::RdpView::cert_lines(presented))
            // As the downgrade stop: the way to clear a pin is the session's, never offered for PROD.
            .when(!self.prod, |d| {
                d.child(chrome::note(
                    "If the server's certificate was really replaced: Edit session > Forget TLS record\u{2026}",
                    color::TEXT_SECONDARY,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, "Certificate changed".into(), body)
    }

    /// The security plate (VNC-UI-R4 M8): what the connection has once connected, else the policy in neutral text
    /// (review VNC-VIEW-R1 M6: before the first attempt too).
    fn security_plate(&self) -> (String, u32, bool) {
        let plain = self
            .session
            .as_ref()
            .is_some_and(|s| s.sequence().unencrypted());
        let connected = matches!(self.phase, Phase::Connected);
        // Review VNC-TUNNEL-R1 §5: on a tunnel the plate says which part is encrypted, from the app's own state.
        if self.path != Path::Direct {
            let via = self
                .names
                .as_ref()
                .map_or(String::new(), |n| cut(&n.via, VIA_PLATE_CHARS));
            return match (connected, plain, self.path) {
                (false, _, _) if matches!(self.phase, Phase::Start | Phase::Ended { .. }) => {
                    ("SSH tunnel".into(), color::TEXT_TERTIARY, false)
                }
                (false, _, _) => (
                    "SSH tunnel (connecting)".into(),
                    color::TEXT_TERTIARY,
                    false,
                ),
                (true, true, Path::TunnelOnward) => (
                    format!("SSH to {via}, then UNENCRYPTED"),
                    color::ERROR,
                    true,
                ),
                (true, false, Path::TunnelOnward) => (
                    format!("SSH to {via} \u{00b7} TLS \u{00b7} X.509"),
                    color::OK,
                    false,
                ),
                (true, true, _) => ("SSH tunnel".into(), color::TEXT_SECONDARY, false),
                (true, false, _) => (
                    "SSH tunnel \u{00b7} TLS \u{00b7} X.509".into(),
                    color::OK,
                    false,
                ),
            };
        }
        let (text, col, warn) = match (&self.phase, plain) {
            (Phase::Connected, true) => ("Not encrypted", color::ERROR, true),
            (Phase::Connected, false) if self.narrowed.pinned => {
                ("TLS \u{00b7} trusted certificate", color::OK, false)
            }
            (Phase::Connected, false) => ("TLS", color::OK, false),
            _ if self.prod || self.entry.desktop.require_tls || self.narrowed.any() => {
                ("TLS required", color::TEXT_TERTIARY, false)
            }
            _ => ("TLS if offered", color::TEXT_TERTIARY, false),
        };
        (text.into(), col, warn)
    }

    /// How the connected session signs in, in neutral text (warning colour only for no password without TLS).
    fn auth_plate(&self) -> Option<(&'static str, u32)> {
        if !matches!(self.phase, Phase::Connected) {
            return None;
        }
        let auth = self.session.as_ref()?.sequence().auth()?;
        if self.sent_saved == Some(self.attempt) && auth.credentials().is_some() {
            return Some(("Saved password", color::TEXT_TERTIARY));
        }
        Some(match auth {
            // Neutral where the SSH tunnel ends on the VNC server's machine (review VNC-TUNNEL-R1 §5).
            Auth::None if matches!(self.path, Path::TunnelLoopback | Path::TunnelSameHost) => {
                ("No password", color::TEXT_TERTIARY)
            }
            Auth::None => ("No password", color::WARN),
            Auth::X509None => ("No password", color::TEXT_TERTIARY),
            Auth::VncAuth | Auth::X509Vnc => ("VNC password", color::TEXT_TERTIARY),
            Auth::X509Plain => ("User + password", color::TEXT_TERTIARY),
        })
    }

    /// What the strip's optional parts take besides the rest, for [`strip_level`].
    fn strip_extra(&self) -> f32 {
        let env = crate::terminal_view::strip_spec_remote(self.environment().as_deref())
            .0
            .map_or(0.0, |_| ENV_PLATE_W);
        let armed = if self.is_armed(Armed::Control) {
            ARMED_LABEL_W
        } else {
            0.0
        };
        let held = if self.remote_held.is_some() || self.remote_available {
            COPY_REMOTE_W
        } else {
            0.0
        };
        env + armed + held
    }

    /// The strip menus' last line: what the clipboard does in this connection.
    fn clipboard_status(&self) -> &'static str {
        match self.clipboard_mode() {
            ClipboardMode::Off => "Clipboard: off",
            // PROD over an unencrypted leg sends nothing and only holds what the remote copies.
            ClipboardMode::Text if self.prod && self.plain_leg() => "Clipboard: off",
            ClipboardMode::Text if self.prod => "Clipboard: paste only (PROD)",
            ClipboardMode::Text => "Clipboard: on",
        }
    }

    fn view_only_label(&self) -> &'static str {
        if !self.view_only {
            "View only"
        } else if self.is_armed(Armed::Control) {
            "Press again to control"
        } else {
            "Control"
        }
    }

    fn strip(&self, focused: bool, level: StripLevel, cx: &mut Context<Self>) -> impl IntoElement {
        let spec = crate::terminal_view::strip_spec_remote(self.environment().as_deref());
        let connected = matches!(self.phase, Phase::Connected);
        let (sec_text, sec_col, sec_warn) = self.security_plate();
        let view_only_plate = connected && self.view_only;
        let hint = if level == StripLevel::Overflow || view_only_plate {
            None
        } else if !connected {
            match &self.phase {
                Phase::Connecting(_) if self.tunnel_opening() => {
                    Some("Opening the SSH tunnel\u{2026}".to_string())
                }
                Phase::Connecting(s) => Some(stage_text(*s).to_string()),
                _ => None,
            }
        } else if self.refreshing() {
            Some("Refreshing\u{2026}".into())
        } else if self.captured {
            Some(match level {
                StripLevel::Full => format!("keyboard captured \u{00b7} {RELEASE_CHORD} releases"),
                _ => format!("{RELEASE_CHORD} releases"),
            })
        } else {
            Some(match level {
                StripLevel::Full => "click or press Enter to control".into(),
                _ => "click to control".into(),
            })
        };
        let bell = self.bell.is_some_and(|b| b.elapsed() < BELL);
        let keys_on = self.input_on();
        let mono_char = 0.62 * size::UI_SECONDARY;
        let mut row = div()
            .h(px(size::IDENTITY_STRIP))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .bg(c(if focused { color::RAISED } else { color::APP }))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .when_some(spec.0.clone(), |d, env| {
                d.child(crate::workspace::env_plate(&env, true))
            })
            // The host gives way last: elided in the middle, never under 12 characters (review VNC-VIEW-R1 M6).
            .child(
                div()
                    .flex_shrink(1.0)
                    .min_w(px(HOST_MIN_CHARS * mono_char + mono_char))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(if focused {
                        color::TEXT
                    } else {
                        color::TEXT_TERTIARY
                    }))
                    .child(self.address()),
            )
            .when(level == StripLevel::Full, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child("VNC \u{00b7} built-in"),
                )
            })
            .child(crate::workspace::plate(sec_text, sec_col, sec_warn))
            .when_some(
                self.auth_plate().filter(|_| level != StripLevel::Overflow),
                |d, (text, col)| d.child(crate::workspace::plate(text.into(), col, false)),
            )
            .when(view_only_plate, |d| {
                d.child(crate::workspace::plate(
                    "VIEW ONLY \u{00b7} input off".into(),
                    color::TEXT_TERTIARY,
                    false,
                ))
            })
            .when(bell, |d| {
                d.child(crate::workspace::plate(
                    "Bell".into(),
                    color::TEXT_TERTIARY,
                    false,
                ))
            })
            .child(div().flex_1())
            .when_some(hint, |d, t| {
                d.child(
                    div()
                        .flex_shrink(1.0)
                        .min_w_0()
                        .truncate()
                        .text_color(c(if self.captured {
                            color::ACCENT
                        } else {
                            color::TEXT_TERTIARY
                        }))
                        .child(t),
                )
            });
        // Remote text held (or only announced) because it arrived while the tab wasn't in use: a local act, so in
        // view-only too.
        if connected && (self.remote_held.is_some() || self.remote_available) {
            row = row.child(
                strip_button("vnc-copy-remote", "Copy remote text")
                    .flex_none()
                    .debug_selector(|| "vnc-copy-remote".into())
                    .tooltip(crate::files_panel::tip(
                        "The remote copied text while you weren't working in this tab, so it wasn't put on your \
                         clipboard. Click to copy it.",
                        &[],
                    ))
                    .on_click(cx.listener(|this, _, _, cx| this.copy_held(cx))),
            );
        }
        if connected {
            if level == StripLevel::Overflow {
                row = row.child(anchored(
                    self.more_anchor.clone(),
                    strip_button("vnc-more", "\u{22ef}")
                        .flex_none()
                        .debug_selector(|| "vnc-more".into())
                        .aria_label("More")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_menu(Menu::More, cx);
                        })),
                ));
            } else {
                // View only for every tab, at every width (VNC-UI-R4 M8); turning it off on PROD takes two presses.
                row = row
                    .child(
                        strip_button("vnc-view-only", self.view_only_label())
                            .flex_none()
                            .debug_selector(|| "vnc-view-only".into())
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_view_only(cx))),
                    )
                    .child(anchored(
                        self.keys_anchor.clone(),
                        strip_button("vnc-keys", "Send keys \u{25be}")
                            .flex_none()
                            .debug_selector(|| "vnc-keys".into())
                            .when(!keys_on, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.input_on() {
                                    this.open_menu(Menu::Keys, cx);
                                }
                            })),
                    ))
                    .child(
                        strip_button("vnc-refresh", "Refresh")
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        strip_button("vnc-disconnect", "Disconnect")
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                    );
            }
        }
        div().flex().flex_col().flex_none().child(row).when_some(
            self.notice.clone(),
            |d, (text, error)| {
                d.child(chrome::notice_row(
                    "vnc-notice",
                    "vnc-notice-dismiss",
                    text,
                    error,
                    cx.listener(|this, _, _, cx| {
                        this.notice = None;
                        cx.notify();
                    }),
                ))
            },
        )
    }

    /// Opens (or closes) a strip menu; its first item takes the focus.
    fn open_menu(&mut self, which: Menu, cx: &mut Context<Self>) {
        if self.menu == Some(which) {
            self.menu = None;
        } else {
            self.menu = Some(which);
            self.focus_menu = true;
        }
        cx.notify();
    }

    /// A menu item ran: a closed menu gives the focus back to the pane (not captured).
    fn after_menu_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_none() {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    fn menu(&self, which: Menu, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let item = |i: usize, id: &'static str, label: String| {
            crate::workspace::focusable(div().id(id))
                .track_focus(&self.menu_stops[i])
                .role(Role::MenuItem)
                .aria_label(label.clone())
                .px_3()
                .py_1()
                .rounded(px(size::R_SM))
                .cursor_pointer()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT))
                .hover(|s| s.bg(c(color::HOVER)))
                .child(label)
        };
        let cad = if self.is_armed(Armed::CtrlAltDel) {
            format!(
                "Send Ctrl+Alt+Del to {}? It can reboot a Linux console.",
                self.address()
            )
        } else {
            "Ctrl+Alt+Del".to_string()
        };
        // Under the button that opened it: Send keys from its left edge, "⋯" to its right edge.
        let root = self.bounds.get();
        let anchor = match which {
            Menu::Keys => self.keys_anchor.get(),
            Menu::More => self.more_anchor.get(),
        };
        let mut d = div()
            .id("vnc-menu")
            .absolute()
            // The menu lies over the desktop: a press on an item must not reach the pane under it (which closes the
            // menu before the item's click completes).
            .occlude()
            .top(px(size::IDENTITY_STRIP))
            .role(Role::Menu)
            .aria_label(match which {
                Menu::Keys => "Send keys",
                Menu::More => "More",
            })
            .p_1()
            .flex()
            .flex_col()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if ev.keystroke.key == "escape" {
                    this.menu = None;
                    window.focus(&this.focus, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        d = if anchor.size.width > px(0.0) {
            match which {
                Menu::Keys => d.left(anchor.origin.x - root.origin.x),
                Menu::More => d.right(
                    (root.origin.x + root.size.width) - (anchor.origin.x + anchor.size.width),
                ),
            }
        } else {
            d.right(px(8.0))
        };
        d = d.child(
            item(0, "vnc-menu-cad", cad)
                .when(!self.input_on(), |d| d.opacity(0.5))
                .when(!self.prod, |d| {
                    d.tooltip(crate::files_panel::tip(
                        "It can reboot a Linux console.",
                        &[],
                    ))
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.ctrl_alt_del(cx);
                    this.after_menu_item(window, cx);
                })),
        );
        // Disabled in view-only and with the clipboard off; the click is the explicit act (ADR-0014 point 16).
        let send_on = self.input_on() && self.clipboard_mode() == ClipboardMode::Text;
        d = d.child(
            item(1, "vnc-menu-send-clipboard", "Send clipboard text".into())
                .debug_selector(|| "vnc-menu-send-clipboard".into())
                .when(!send_on, |d| d.opacity(0.5))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_clipboard(window, cx);
                    this.after_menu_item(window, cx);
                })),
        );
        if which == Menu::More {
            d = d
                .child(
                    item(2, "vnc-menu-view-only", self.view_only_label().into()).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.toggle_view_only(cx);
                            this.after_menu_item(window, cx);
                        }),
                    ),
                )
                .child(
                    item(3, "vnc-menu-refresh", "Refresh".into()).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.refresh(cx);
                            this.after_menu_item(window, cx);
                        },
                    )),
                )
                .child(
                    item(4, "vnc-menu-disconnect", "Disconnect".into())
                        .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                );
        }
        // Not an item: what the clipboard does here.
        d.child(
            div()
                .px_3()
                .py_1()
                .text_size(px(size::UI_SECONDARY))
                .text_color(c(color::TEXT_TERTIARY))
                .child(self.clipboard_status()),
        )
    }
}

/// `button` with its drawn bounds noted in `cell` (where its menu opens).
fn anchored(cell: Rc<Cell<Bounds<Pixels>>>, button: gpui::Stateful<gpui::Div>) -> gpui::Div {
    div().relative().flex_none().child(button).child(
        canvas(move |b, _, _| cell.set(b), |_, _, _, _| {})
            .absolute()
            .size_full(),
    )
}

impl Render for VncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired.drain(..) {
            let _ = window.drop_image(img);
        }
        if std::mem::take(&mut self.pending_restart) {
            self.start(Attempt::Again, window, cx);
        }
        let connected = matches!(self.phase, Phase::Connected);
        if connected && self.visible {
            self.upload();
        }
        let focused = self.focus.contains_focused(window, cx);
        let tiles: Vec<(Rect, Arc<RenderImage>)> = if connected {
            self.tiles
                .iter()
                .map(|t| (t.rect, t.image.clone()))
                .collect()
        } else {
            Vec::new()
        };
        let remote = self.remote;
        let bounds_cell = self.bounds.clone();
        // The strip's level from the last frame's width; a new width that changes it draws once more (review
        // VNC-VIEW-R1 M6).
        let extra = self.strip_extra();
        let level = strip_level(f32::from(self.bounds.get().size.width), extra);
        let me = cx.entity_id();
        let input_entity = cx.entity();
        let input_focus = self.focus.clone();
        let surface = canvas(
            move |bounds, _, cx| {
                bounds_cell.set(bounds);
                if strip_level(f32::from(bounds.size.width), extra) != level {
                    cx.notify(me);
                }
            },
            move |bounds, _, window, cx| {
                window.handle_input(
                    &input_focus,
                    ElementInputHandler::new(bounds, input_entity),
                    cx,
                );
                tiles::paint(bounds, remote, tiles, window);
            },
        )
        .absolute()
        .size_full();
        let phase = self.phase.clone();
        let overlay = match &phase {
            Phase::Connected => {
                self.stop_count.set(0);
                None
            }
            Phase::Start => Some(self.start_card(cx)),
            Phase::Connecting(s) => Some(self.connecting_card(*s, cx)),
            Phase::Unencrypted => Some(self.unencrypted_card(cx)),
            Phase::Password(k) => Some(self.password_card(*k, cx)),
            Phase::Trust(info) => Some(self.trust_card(info, cx)),
            Phase::Changed { pinned, presented } => Some(self.changed_card(pinned, presented, cx)),
            Phase::Ended { card, detail } => Some(self.policy_card(card, detail.as_deref(), cx)),
        };
        // A hidden tab keeps the request until it is shown.
        if overlay.is_some() && self.visible && std::mem::take(&mut self.focus_card) {
            self.focus_first_stop(window, cx);
        }
        let menu = self.menu.filter(|_| connected).map(|m| self.menu(m, cx));
        if menu.is_some() && std::mem::take(&mut self.focus_menu) {
            window.focus(&self.menu_stops[0], cx);
        }
        let (sec_text, _, _) = self.security_plate();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(self.strip(focused, level, cx))
            .child(
                div()
                    .id("vnc-desktop")
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .overflow_hidden()
                    .bg(c(if connected { 0x000000 } else { color::TERMINAL }))
                    .track_focus(&self.focus)
                    .key_context("RemoteDesktop")
                    .aria_label(format!("Remote desktop, {}, {sec_text}", self.address()))
                    .capture_key_down(cx.listener(Self::card_key_capture))
                    .on_key_down(cx.listener(Self::key_down))
                    .on_key_up(cx.listener(Self::key_up))
                    .on_action(
                        cx.listener(|this, _: &crate::FocusNextControl, window, cx| {
                            this.tab_action(false, window, cx)
                        }),
                    )
                    .on_action(
                        cx.listener(|this, _: &crate::FocusPrevControl, window, cx| {
                            this.tab_action(true, window, cx)
                        }),
                    )
                    .on_modifiers_changed(cx.listener(Self::modifiers_changed))
                    .on_any_mouse_down(cx.listener(Self::mouse_down))
                    .capture_any_mouse_up(cx.listener(Self::mouse_up))
                    .on_mouse_move(cx.listener(Self::mouse_move))
                    .on_scroll(cx.listener(Self::scroll))
                    .child(surface)
                    .when_some(overlay, |d, card| {
                        d.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p_4()
                                .child(card),
                        )
                    }),
            )
            .children(menu)
    }
}

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// OS text input while the keyboard is captured: committed text goes to the remote as keysyms; pre-edit text is
/// held until the input method commits it.
impl EntityInputHandler for VncView {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let units: Vec<u16> = self
            .marked
            .as_deref()
            .unwrap_or("")
            .encode_utf16()
            .collect();
        let end = range.end.min(units.len());
        let start = range.start.min(end);
        adjusted_range.replace(start..end);
        Some(String::from_utf16_lossy(&units[start..end]))
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.marked.as_deref().map_or(0, utf16_len);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.marked.as_deref().map(|m| 0..utf16_len(m))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        if self.marked.take().is_some() {
            self.keyboard.composition_changed();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        if self.marked.take().is_some() {
            self.keyboard.composition_changed();
        }
        if !self.takes_text() || !self.focus.is_focused(window) {
            return;
        }
        let out = self.keyboard.text(text);
        self.last_input = Some(Instant::now());
        self.send(&out);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<std::ops::Range<usize>>,
        new_text: &str,
        _: Option<std::ops::Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        if !self.takes_text() {
            return;
        }
        self.keyboard.composition_changed();
        self.marked = (!new_text.is_empty()).then(|| new_text.to_string());
    }

    fn bounds_for_range(
        &mut self,
        _: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(Bounds::new(element_bounds.origin, gsize(px(1.0), px(20.0))))
    }

    fn character_index_for_point(
        &mut self,
        _: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.takes_text()
    }
}

/// Whether text the remote copied may reach the local clipboard by itself (otherwise it is held for "Copy remote
/// text"): only while the user works in the tab (captured, not view-only), and never on a PROD tab whose route has
/// an unencrypted leg, where anyone on the path could put text there.
fn remote_may_write(captured: bool, input_on: bool, prod: bool, plain_leg: bool) -> bool {
    captured && input_on && !(prod && plain_leg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Entity, TestAppContext, VisualTestContext};
    use myxterm_remote_display::supervisor::{Frame, TrySend};
    use myxterm_vnc::clipboard::{ServerCaps, Wire};
    use myxterm_vnc::proto::{Command, FailPhase, Offered, allowed, connected_frame, failed_frame};
    use std::cell::RefCell;

    #[test]
    fn the_strip_folds_by_width_and_by_what_it_carries() {
        assert_eq!(strip_level(1280.0, 0.0), StripLevel::Full);
        assert_eq!(strip_level(820.0, 0.0), StripLevel::Full);
        assert_eq!(strip_level(700.0, 0.0), StripLevel::Compact);
        assert_eq!(strip_level(559.0, 0.0), StripLevel::Overflow);
        assert_eq!(strip_level(0.0, 0.0), StripLevel::Overflow);
        // The PROD plate and an armed "Press again to control" fold it sooner (review VNC-VIEW-R1 M6).
        assert_eq!(
            strip_level(820.0, ENV_PLATE_W + ARMED_LABEL_W),
            StripLevel::Compact
        );
        assert_eq!(strip_level(600.0, ENV_PLATE_W), StripLevel::Overflow);
    }

    #[test]
    fn the_engine_exit_reads_as_our_sentence() {
        assert_eq!(engine_stopped_text(None), "It stopped unexpectedly.");
        assert_eq!(
            engine_stopped_text(Some("the VNC engine exited unexpectedly (exit status: 3)")),
            "It stopped unexpectedly (exit status: 3)."
        );
        assert_eq!(
            engine_stopped_text(Some("the VNC engine stopped: event out of order")),
            "It stopped unexpectedly (event out of order)."
        );
        assert_eq!(
            engine_stopped_text(Some("the VNC engine exited unexpectedly")),
            "It stopped unexpectedly."
        );
    }

    /// Review VNC-VIEW-R1 M1: no card on a PROD tab offers the system app or a connection without TLS, also one
    /// built before the tab became PROD.
    #[test]
    fn prod_cards_never_offer_a_way_around_the_policy() {
        let card = |b: &[Button]| ended_card("t", "b", b);
        use Button::*;
        let all = card(&[EditSession, Close, SystemClient, ConnectWithoutTls]);
        assert_eq!(card_buttons(true, &all), [EditSession, Close]);
        assert_eq!(card_buttons(false, &all), all.buttons);
        assert_eq!(card_buttons(true, &card(&[SystemClient, Close])), [Close]);
        assert_eq!(card_buttons(true, &card(&[SystemClient])), [Close]);
    }

    /// A helper the test speaks for: what it reports, what it was sent, whether it was stopped.
    #[derive(Default)]
    struct Helper {
        events: RefCell<Vec<Update<Event>>>,
        sent: RefCell<Vec<Command>>,
        stopped: Cell<bool>,
        fb: RefCell<myxterm_remote_display::Framebuffer>,
    }

    impl Helper {
        fn sent(&self, f: impl Fn(&Command) -> bool) -> usize {
            self.sent.borrow().iter().filter(|c| f(c)).count()
        }
    }

    struct FakePipe(Rc<Helper>);

    impl Pipe for FakePipe {
        fn try_send(&self, f: Frame) -> TrySend {
            let c = Command::decode(f[4], &f[5..]).expect("a command");
            self.0.sent.borrow_mut().push(c);
            TrySend::Sent
        }
        fn send_or_drop(&self, f: Frame) -> bool {
            matches!(self.try_send(f), TrySend::Sent)
        }
        fn disconnect(&self) {
            self.0.stopped.set(true);
        }
        fn poll(&self, out: &mut Vec<Update<Event>>) {
            out.append(&mut self.0.events.borrow_mut());
        }
        fn framebuffer(&self, f: &mut dyn FnMut(&mut myxterm_remote_display::Framebuffer)) {
            f(&mut self.0.fb.borrow_mut())
        }
    }

    /// The test's data folder (records, pins) and every helper the view started.
    struct Lab {
        dir: PathBuf,
        helpers: Rc<RefCell<Vec<Rc<Helper>>>>,
        requests: Rc<RefCell<Vec<Request>>>,
        /// The engine is installed.
        engine: Rc<Cell<bool>>,
        /// How often the view asked for the engine.
        asked: Rc<Cell<usize>>,
    }

    impl Lab {
        fn new(name: &str) -> Lab {
            let dir = std::env::temp_dir()
                .join(format!("myxterm-vnc-view-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Lab {
                dir,
                helpers: Rc::default(),
                requests: Rc::default(),
                engine: Rc::new(Cell::new(true)),
                asked: Rc::default(),
            }
        }
        fn records(&self) -> PathBuf {
            self.dir.join("vnc_security.txt")
        }
        fn pins(&self) -> PathBuf {
            self.dir.join("cert_pins.txt")
        }
        fn helper(&self, i: usize) -> Rc<Helper> {
            self.helpers.borrow()[i].clone()
        }
        fn dialled(&self) -> usize {
            self.helpers.borrow().len()
        }
        fn request(&self, i: usize) -> Request {
            self.requests.borrow()[i].clone()
        }
        fn record(&self, word: Word) {
            Records::open(&self.records())
                .and_then(|mut r| r.record(None, "192.0.2.20", VNC_PORT, word))
                .unwrap();
        }
        fn recorded(&self) -> Option<Word> {
            Records::open(&self.records())
                .unwrap()
                .lookup(None, "192.0.2.20", VNC_PORT)
                .unwrap()
        }
        fn dial(&self) -> FakeDial {
            let (helpers, requests) = (self.helpers.clone(), self.requests.clone());
            let (engine, asked) = (self.engine.clone(), self.asked.clone());
            Rc::new(move |r: &Request| {
                asked.set(asked.get() + 1);
                if !engine.get() {
                    return None;
                }
                let h = Rc::new(Helper::default());
                helpers.borrow_mut().push(h.clone());
                requests.borrow_mut().push(r.clone());
                Some(Box::new(FakePipe(h)) as Box<dyn Pipe>)
            })
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn entry(prod: bool) -> Entry {
        Entry {
            id: "s-vnc".into(),
            name: "vnc lab".into(),
            kind: myxterm_sessions::Kind::Vnc,
            host: "192.0.2.20".into(),
            environment: prod.then(|| "prod".into()),
            ..Default::default()
        }
    }

    fn offer(chosen: u8, offered: &[u8]) -> Event {
        Event::Security {
            minor: 8,
            offered: Offered::from_types(offered),
            chosen,
            nonce: 7,
        }
    }

    fn subtype(subtype: u32) -> Event {
        Event::TlsSubtype { subtype }
    }

    fn verified() -> Event {
        Event::TlsVerified { sha256: [5; 32] }
    }

    fn asks(kind: CredentialKind) -> Event {
        Event::NeedPassword { nonce: 9, kind }
    }

    fn up(auth: Auth) -> Event {
        let f = connected_frame(1280, 720, auth, b"desk");
        Event::decode(f[4], &f[5..]).unwrap()
    }

    fn fail(phase: FailPhase, kind: FailKind, n0: u32) -> Event {
        let mut n = [0u32; 10];
        n[0] = n0;
        let f = failed_frame(phase, kind, n, b"");
        Event::decode(f[4], &f[5..]).unwrap()
    }

    /// The server closed while a card waited (the helper then exits).
    fn closed_under_card() -> Event {
        fail(FailPhase::Auth, FailKind::ClosedBeforeConnected, 3)
    }

    fn cert(sha: [u8; 32]) -> Box<CertInfo> {
        Box::new(CertInfo {
            subject: "CN=lab".into(),
            issuer: "CN=lab".into(),
            sans: Vec::new(),
            not_before: None,
            not_after: None,
            sha256: sha,
            error: "self-signed".into(),
        })
    }

    struct Host {
        vnc: Entity<VncView>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .key_context("Workspace")
                .child(self.vnc.clone())
        }
    }

    fn view<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        entry: Entry,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings());
            cx.bind_keys(crate::text_input::key_bindings());
        });
        let (dial, records, pins) = (lab.dial(), lab.records(), lab.pins());
        let (host, cx) = cx.add_window_view(move |window, cx| Host {
            vnc: cx.new(|cx| VncView::new_for_test(&entry, dial, records, pins, window, cx)),
        });
        cx.simulate_resize(gpui::size(px(1280.0), px(720.0)));
        let vnc = host.read_with(cx, |h, _| h.vnc.clone());
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&vnc.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        (vnc, cx)
    }

    fn show(vnc: &Entity<VncView>, cx: &mut VisualTestContext, shown: bool) {
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.set_visible(shown, window, cx)));
        cx.run_until_parked();
    }

    /// The helper reports `events` (checked by the Sequence as from a real one) and the view takes them.
    fn feed(
        h: &Helper,
        vnc: &Entity<VncView>,
        cx: &mut VisualTestContext,
        events: impl IntoIterator<Item = Event>,
    ) {
        h.events
            .borrow_mut()
            .extend(events.into_iter().map(Update::Event));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
        cx.run_until_parked();
    }

    fn exits(h: &Helper, vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        h.events.borrow_mut().push(Update::Exited(None));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
        cx.run_until_parked();
    }

    fn phase(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Phase {
        cx.update(|_, cx| vnc.read(cx).phase.clone())
    }

    fn ended_title(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> String {
        match phase(vnc, cx) {
            Phase::Ended { card, .. } => card.title,
            p => panic!("not ended: {p:?}"),
        }
    }

    fn focused(vnc: &Entity<VncView>, cx: &mut VisualTestContext, i: usize) -> bool {
        let h = cx.update(|_, cx| vnc.read(cx).stops[i].clone());
        cx.update(|window, _| h.is_focused(window))
    }

    fn password_focused(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| {
            vnc.read(cx)
                .password
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    }

    fn password_empty(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| vnc.read(cx).password.read(cx).is_empty())
    }

    /// A tab connected over TLS without a password (PROD: started as if confirmed).
    fn connected<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        prod: bool,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        connected_with(cx, lab, prod, true)
    }

    /// [`connected`] with the clipboard setting on or off for this tab.
    fn connected_with<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        prod: bool,
        clipboard: bool,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        let (vnc, cx) = view(cx, lab, entry(prod));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.clipboard_for_test = Some(clipboard)));
        show(&vnc, cx, true);
        if prod {
            cx.update(|window, cx| {
                vnc.update(cx, |v, cx| v.start(Attempt::New { arm: false }, window, cx))
            });
            cx.run_until_parked();
        }
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [subtype(security::X509_NONE), verified(), up(Auth::X509None)],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        (vnc, cx)
    }

    fn sent(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Vec<String> {
        cx.update(|_, cx| vnc.update(cx, |v, _| std::mem::take(&mut v.sent_for_test)))
    }

    fn click(vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        let at = cx.update(|_, cx| vnc.read(cx).bounds.get()).center();
        cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
    }

    /// Enter pressed and released (GPUI clicks a focused button on key up).
    fn press_enter(cx: &mut VisualTestContext) {
        cx.simulate_keystrokes("enter");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").expect("key"),
        });
        cx.run_until_parked();
    }

    fn click_on(selector: &'static str, cx: &mut VisualTestContext) {
        let b = cx.debug_bounds(selector).expect(selector);
        cx.simulate_click(b.center(), gpui::Modifiers::none());
        cx.run_until_parked();
    }

    fn set_clipboard(cx: &mut VisualTestContext, text: &str) {
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
    }

    fn clipboard(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()))
    }

    /// What the helper got from command `from` on: clipboard text as its bytes, keys as their keysym and direction.
    fn log(h: &Helper, from: usize) -> Vec<String> {
        h.sent.borrow()[from..]
            .iter()
            .filter_map(|c| match c {
                Command::CutText { text, .. } => Some(format!("text {:?}", text.as_str())),
                Command::ClipRequest => Some("request".into()),
                Command::Key { keysym, down } => Some(format!("key {keysym:#x} {down}")),
                _ => None,
            })
            .collect()
    }

    fn texts(h: &Helper) -> usize {
        h.sent(|c| matches!(c, Command::CutText { .. }))
    }

    /// The wire of every text sent.
    fn wires(h: &Helper) -> Vec<Wire> {
        h.sent
            .borrow()
            .iter()
            .filter_map(|c| match c {
                Command::CutText { wire, .. } => Some(*wire),
                _ => None,
            })
            .collect()
    }

    fn requests(h: &Helper) -> usize {
        h.sent(|c| matches!(c, Command::ClipRequest))
    }

    /// The server's extended clipboard caps: every action, text up to `direct_max` bytes sent directly.
    fn caps(h: &Helper, vnc: &Entity<VncView>, cx: &mut VisualTestContext, direct_max: u32) {
        feed(
            h,
            vnc,
            cx,
            [Event::ClipboardCaps(ServerCaps {
                flags: ServerCaps::ALL,
                direct_max,
            })],
        );
    }

    const AVAILABLE: Event = Event::RemoteClipboard(RemoteClip::Available);

    fn copy_remote_shown(cx: &mut VisualTestContext) -> bool {
        cx.debug_bounds("vnc-copy-remote").is_some()
    }

    fn remote_copied(text: &[u8]) -> Event {
        Event::CutText(RemoteText::from_latin1(text).expect("text"))
    }

    fn held(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| {
            vnc.read(cx)
                .remote_held
                .as_ref()
                .map(|t| t.as_str().to_string())
        })
    }

    fn notice(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| vnc.read(cx).notice.as_ref().map(|n| n.0.clone()))
    }

    const CTRL_V: [&str; 4] = [
        "key 0xffe3 true",
        "key 0x76 true",
        "key 0x76 false",
        "key 0xffe3 false",
    ];

    /// Clipboard blocking test 8: the text goes before the paste chord's keys; text the remote copied (or the text
    /// sent last) is not sent back, only the keys go.
    #[gpui::test]
    fn a_paste_sends_the_text_before_the_keys_and_never_echoes(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-paste");
        let (vnc, cx) = connected(cx, &lab, false);
        assert_eq!(
            lab.request(0).clipboard,
            ClipboardMode::Text,
            "on by default"
        );
        click(&vnc, cx);
        let h = lab.helper(0);
        set_clipboard(cx, "h\u{e9}llo\r\nworld\u{7}");
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        let got = log(&h, n);
        assert_eq!(got[0], "text \"h\u{e9}llo\\nworld\"", "{got:?}");
        assert_eq!(&got[1..4], &CTRL_V[..3], "{got:?}");
        // The same text again: the remote has it.
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert!(!log(&h, n).iter().any(|l| l.starts_with("text")));
        assert!(
            log(&h, n).contains(&CTRL_V[1].to_string()),
            "the key still goes"
        );
        // The remote copies (right after input, over TLS): on the clipboard, and a paste sends only the keys.
        feed(&h, &vnc, cx, [remote_copied(b"from remote")]);
        assert_eq!(clipboard(cx).as_deref(), Some("from remote"));
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        let got = log(&h, n);
        assert!(!got.iter().any(|l| l.starts_with("text")), "{got:?}");
        assert!(got.contains(&CTRL_V[1].to_string()), "{got:?}");
    }

    /// The echo guard covers only what the remote copied last: once its clipboard changed (it copied something
    /// that was held, or a local paste replaced it, or the connection ended), pasting that text sends it again.
    #[gpui::test]
    fn the_echo_guard_ends_when_the_remote_clipboard_changes(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-echo");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        let release = if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        };
        // (a) X is written, then the remote copies Y while the tab is released (held): pasting X sends X.
        click(&vnc, cx);
        feed(&h, &vnc, cx, [remote_copied(b"x text")]);
        assert_eq!(clipboard(cx).as_deref(), Some("x text"));
        cx.simulate_keystrokes(release);
        feed(&h, &vnc, cx, [remote_copied(b"y text")]);
        assert_eq!(held(&vnc, cx).as_deref(), Some("y text"));
        click(&vnc, cx);
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(log(&h, n)[0], "text \"x text\"");
        // (b) X written again, a local T pasted, then X pasted: X goes.
        feed(&h, &vnc, cx, [remote_copied(b"x text")]);
        assert_eq!(clipboard(cx).as_deref(), Some("x text"));
        set_clipboard(cx, "t text");
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(log(&h, n)[0], "text \"t text\"");
        set_clipboard(cx, "x text");
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(log(&h, n)[0], "text \"x text\"");
        // (c) The connection ends: nothing of its clipboard is remembered.
        feed(&h, &vnc, cx, [remote_copied(b"z text")]);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let v = vnc.read(cx);
            assert!(v.remote_echo.is_none() && v.last_sent.is_none() && v.remote_held.is_none());
        });
    }

    /// Design A7: on a PROD tab whose route has an unencrypted leg, remote text is only ever held.
    #[test]
    fn prod_over_an_unencrypted_leg_only_holds_remote_text() {
        for captured in [false, true] {
            for input_on in [false, true] {
                for prod in [false, true] {
                    for plain in [false, true] {
                        let want = captured && input_on && !(prod && plain);
                        assert_eq!(
                            super::remote_may_write(captured, input_on, prod, plain),
                            want,
                            "{captured} {input_on} {prod} {plain}"
                        );
                    }
                }
            }
        }
        assert!(!super::remote_may_write(true, true, true, true));
    }

    /// Clipboard blocking test 9: focus, capture, a change of the local clipboard and release send no text.
    #[gpui::test]
    fn focus_capture_a_clipboard_change_and_release_send_no_text(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-quiet");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        set_clipboard(cx, "secret");
        cx.update(|window, cx| window.focus(&vnc.focus_handle(cx), cx));
        cx.run_until_parked();
        click(&vnc, cx);
        set_clipboard(cx, "another secret");
        cx.run_until_parked();
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        });
        click(&vnc, cx);
        cx.simulate_keystrokes("a");
        assert_eq!(texts(&h), 0);
    }

    /// Clipboard blocking test 10: view-only (any tab) and a PROD tab before control send no text, by chord or menu;
    /// the same with the extended clipboard (its blocking test 30).
    #[gpui::test]
    fn view_only_and_prod_before_control_send_no_text(cx: &mut TestAppContext) {
        for (prod, with_caps) in [(false, false), (true, false), (false, true), (true, true)] {
            let lab = Lab::new(match (prod, with_caps) {
                (false, false) => "clip-view",
                (true, false) => "clip-prod-view",
                (false, true) => "clip-view-ext",
                (true, true) => "clip-prod-view-ext",
            });
            let (vnc, cx) = connected(&mut *cx, &lab, prod);
            if with_caps {
                caps(&lab.helper(0), &vnc, cx, 65535);
            }
            click(&vnc, cx);
            if !prod {
                cx.update(|_, cx| vnc.update(cx, |v, cx| v.toggle_view_only(cx)));
            }
            assert!(cx.update(|_, cx| vnc.read(cx).view_only));
            set_clipboard(cx, "text");
            cx.simulate_keystrokes("ctrl-v");
            cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
            cx.run_until_parked();
            let h = lab.helper(0);
            assert_eq!(texts(&h), 0, "prod {prod}, caps {with_caps}");
            assert_eq!(
                h.sent(|c| matches!(c, Command::Key { keysym: 0x76, .. })),
                0
            );
        }
    }

    /// The menu item is the act: it sends the clipboard's text without the keyboard being captured, and says so
    /// when the clipboard holds no text.
    #[gpui::test]
    fn send_clipboard_text_in_the_menu_sends_without_capture(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-menu");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        set_clipboard(cx, "menu text");
        click_on("vnc-keys", cx);
        assert!(cx.update(|_, cx| vnc.read(cx).menu.is_some()));
        click_on("vnc-menu-send-clipboard", cx);
        assert!(
            cx.update(|_, cx| vnc.read(cx).menu.is_none()),
            "the item closes the menu"
        );
        assert_eq!(log(&h, 0), ["text \"menu text\""]);
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(String::new())));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
        assert_eq!(
            notice(&vnc, cx).as_deref(),
            Some("The clipboard holds no text.")
        );
        // Characters Latin-1 can't carry: nothing goes, and the notice says why.
        set_clipboard(cx, "\u{41f}\u{440}\u{438}\u{432}\u{435}\u{442}");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
        assert_eq!(texts(&h), 1);
        assert!(notice(&vnc, cx).is_some_and(|n| n.contains("Western European")));
    }

    /// Clipboard blocking test 11: a multi-line paste into PROD needs a second press of the same text within 5 s;
    /// the first press sends neither the text nor the key; the same with the extended clipboard (its test 30).
    #[gpui::test]
    fn prod_multi_line_paste_needs_a_second_press(cx: &mut TestAppContext) {
        for with_caps in [false, true] {
            let lab = Lab::new(if with_caps {
                "clip-prod-ext"
            } else {
                "clip-prod"
            });
            let (vnc, cx) = connected(&mut *cx, &lab, true);
            if with_caps {
                caps(&lab.helper(0), &vnc, cx, 65535);
            }
            cx.update(|_, cx| {
                vnc.update(cx, |v, cx| {
                    v.toggle_view_only(cx);
                    v.toggle_view_only(cx);
                })
            });
            assert!(!cx.update(|_, cx| vnc.read(cx).view_only), "control taken");
            click(&vnc, cx);
            let h = lab.helper(0);
            let press = |cx: &mut VisualTestContext| {
                let n = h.sent.borrow().len();
                cx.simulate_keystrokes("ctrl-v");
                log(&h, n)
            };
            set_clipboard(cx, "one\ntwo");
            assert!(press(cx).is_empty(), "first press: nothing");
            assert!(
                notice(&vnc, cx)
                    .is_some_and(|n| n.contains("press paste again within 5 s to paste 2 lines"))
            );
            let got = press(cx);
            assert_eq!(got[0], "text \"one\\ntwo\"", "{got:?}");
            assert!(got.contains(&CTRL_V[1].to_string()), "{got:?}");
            // Asked, then more than 5 s: asked again.
            set_clipboard(cx, "three\nfour");
            assert!(press(cx).is_empty());
            cx.update(|_, cx| {
                vnc.update(cx, |v, _| {
                    v.prod_paste = v.prod_paste.map(|(h, at)| (h, at - Duration::from_secs(6)))
                })
            });
            assert!(press(cx).is_empty(), "too late: asked again");
            // Asked, then another text: asked again.
            set_clipboard(cx, "five\nsix");
            assert!(press(cx).is_empty(), "another text: asked again");
            assert_eq!(press(cx)[0], "text \"five\\nsix\"");
            // One line needs no second press.
            set_clipboard(cx, "seven");
            assert_eq!(press(cx)[0], "text \"seven\"");
            assert!(wires(&h).iter().all(|w| *w
                == if with_caps {
                    Wire::Extended
                } else {
                    Wire::Classic
                }));
        }
    }

    /// Clipboard blocking test 12 (encrypted route): remote text goes on the clipboard right after input in the
    /// captured tab, otherwise it is held behind "Copy remote text", which writes it and clears the hold; the same
    /// with the extended clipboard (its test 30).
    #[gpui::test]
    fn remote_text_is_written_only_right_after_input_else_held(cx: &mut TestAppContext) {
        for with_caps in [false, true] {
            let lab = Lab::new(if with_caps {
                "clip-remote-ext"
            } else {
                "clip-remote"
            });
            let (vnc, cx) = connected(&mut *cx, &lab, false);
            if with_caps {
                caps(&lab.helper(0), &vnc, cx, 65535);
            }
            let h = lab.helper(0);
            set_clipboard(cx, "local");
            feed(&h, &vnc, cx, [remote_copied(b"no input yet")]);
            assert_eq!(clipboard(cx).as_deref(), Some("local"));
            assert_eq!(held(&vnc, cx).as_deref(), Some("no input yet"));
            click(&vnc, cx);
            feed(&h, &vnc, cx, [remote_copied(b"right after input")]);
            assert_eq!(clipboard(cx).as_deref(), Some("right after input"));
            assert_eq!(held(&vnc, cx), None);
            // More than 3 s after the last input: held.
            cx.update(|_, cx| {
                vnc.update(cx, |v, _| {
                    v.last_input = v.last_input.map(|t| t - Duration::from_secs(4))
                })
            });
            feed(&h, &vnc, cx, [remote_copied(b"late")]);
            assert_eq!(clipboard(cx).as_deref(), Some("right after input"));
            assert_eq!(held(&vnc, cx).as_deref(), Some("late"));
            click_on("vnc-copy-remote", cx);
            assert_eq!(clipboard(cx).as_deref(), Some("late"));
            assert_eq!(held(&vnc, cx), None);
            assert!(
                cx.debug_bounds("vnc-copy-remote").is_none(),
                "the button goes with the hold"
            );
            // Not captured: held, even right after input.
            click(&vnc, cx);
            cx.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-;"
            } else {
                "ctrl-shift-space"
            });
            feed(&h, &vnc, cx, [remote_copied(b"uncaptured")]);
            assert_eq!(held(&vnc, cx).as_deref(), Some("uncaptured"));
            // View-only: held.
            click(&vnc, cx);
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.toggle_view_only(cx)));
            feed(&h, &vnc, cx, [remote_copied(b"view only")]);
            assert_eq!(held(&vnc, cx).as_deref(), Some("view only"));
            assert_eq!(clipboard(cx).as_deref(), Some("late"));
            assert!(cx.debug_bounds("vnc-copy-remote").is_some());
        }
    }

    /// Clipboard blocking test 12 (unencrypted route): remote text is written only right after a copy chord; the
    /// same with the extended clipboard (its test 30).
    #[gpui::test]
    fn without_encryption_remote_text_is_written_only_after_a_copy_chord(cx: &mut TestAppContext) {
        for with_caps in [false, true] {
            let lab = Lab::new(if with_caps {
                "clip-plain-ext"
            } else {
                "clip-plain"
            });
            let (vnc, cx) = view(&mut *cx, &lab, entry(false));
            cx.update(|_, cx| vnc.update(cx, |v, _| v.clipboard_for_test = Some(true)));
            show(&vnc, cx, true);
            let h = lab.helper(0);
            feed(&h, &vnc, cx, [offer(security::NONE, &[1])]);
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
            feed(&h, &vnc, cx, [up(Auth::None)]);
            if with_caps {
                caps(&h, &vnc, cx, 65535);
            }
            click(&vnc, cx);
            set_clipboard(cx, "local");
            feed(&h, &vnc, cx, [remote_copied(b"after a click")]);
            assert_eq!(clipboard(cx).as_deref(), Some("local"));
            assert_eq!(held(&vnc, cx).as_deref(), Some("after a click"));
            cx.simulate_keystrokes("ctrl-c");
            feed(&h, &vnc, cx, [remote_copied(b"after copy")]);
            assert_eq!(clipboard(cx).as_deref(), Some("after copy"));
            // The first unencrypted paste says where the text goes.
            set_clipboard(cx, "pasted");
            cx.simulate_keystrokes("ctrl-v");
            assert_eq!(texts(&h), 1);
            assert!(notice(&vnc, cx).is_some_and(|n| n.contains("unencrypted")));
            assert_eq!(
                wires(&h),
                [if with_caps {
                    Wire::Extended
                } else {
                    Wire::Classic
                }]
            );
        }
    }

    /// Clipboard blocking test 13: the hold keeps only the newest text and is wiped when the connection ends.
    #[gpui::test]
    fn the_hold_keeps_the_newest_text_and_is_wiped_on_disconnect(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-hold");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [remote_copied(b"one"), remote_copied(b"two")]);
        assert_eq!(held(&vnc, cx).as_deref(), Some("two"));
        feed(&h, &vnc, cx, [remote_copied(b"three")]);
        assert_eq!(held(&vnc, cx).as_deref(), Some("three"));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        assert_eq!(held(&vnc, cx), None);
    }

    /// Clipboard blocking test 14: ⌘V goes as Ctrl+V on macOS with the clipboard on (text first); with it off, and
    /// on other systems, the platform key stays Super and no text goes.
    #[gpui::test]
    fn cmd_v_is_ctrl_v_on_macos_only_with_the_clipboard_on(cx: &mut TestAppContext) {
        for on in [true, false] {
            let lab = Lab::new(if on { "clip-cmd-on" } else { "clip-cmd-off" });
            let (vnc, cx) = connected_with(&mut *cx, &lab, false, on);
            click(&vnc, cx);
            set_clipboard(cx, "cmd text");
            let h = lab.helper(0);
            let n = h.sent.borrow().len();
            cx.simulate_keystrokes("cmd-v");
            let got = log(&h, n);
            if on && cfg!(target_os = "macos") {
                assert_eq!(got[0], "text \"cmd text\"", "{got:?}");
                assert!(got.contains(&"key 0xffe3 true".to_string()), "{got:?}");
                assert!(!got.contains(&"key 0xffeb true".to_string()), "{got:?}");
            } else {
                assert!(!got.iter().any(|l| l.starts_with("text")), "{got:?}");
                assert!(!got.contains(&"key 0xffe3 true".to_string()), "{got:?}");
            }
        }
    }

    /// Clipboard blocking test 15: with the setting off the connect request says so, no text goes, and the remote's
    /// copies show one notice per tab.
    #[gpui::test]
    fn with_the_setting_off_the_request_says_so_and_one_notice_shows(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-off");
        let (vnc, cx) = connected_with(cx, &lab, false, false);
        assert_eq!(lab.request(0).clipboard, ClipboardMode::Off);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [Event::CutTextDropped { count: 1, bytes: 3 }]);
        assert_eq!(notice(&vnc, cx).as_deref(), Some(CLIPBOARD_OFF_NOTICE));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.notice = None));
        feed(&h, &vnc, cx, [Event::CutTextDropped { count: 2, bytes: 6 }]);
        assert_eq!(notice(&vnc, cx), None, "once per tab");
        click(&vnc, cx);
        set_clipboard(cx, "text");
        cx.simulate_keystrokes("ctrl-v");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
        assert_eq!(texts(&h), 0);
        assert_eq!(
            h.sent(|c| matches!(
                c,
                Command::Key {
                    keysym: 0x76,
                    down: true
                }
            )),
            1,
            "the chord goes as typed"
        );
    }

    /// Extended clipboard blocking test 24: the remote's word that it holds text never asks for it by itself:
    /// not uncaptured, not in view-only, not 3 s after the last input. "Copy remote text" asks exactly once.
    #[gpui::test]
    fn a_request_is_never_sent_while_held_and_unclicked(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-unclicked");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 0);
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert_eq!(requests(&h), 0, "uncaptured");
        assert!(copy_remote_shown(cx));
        click(&vnc, cx);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.toggle_view_only(cx)));
        assert!(cx.update(|_, cx| vnc.read(cx).view_only));
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert_eq!(requests(&h), 0, "view-only");
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.toggle_view_only(cx)));
        click(&vnc, cx);
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.last_input = v.last_input.map(|t| t - Duration::from_secs(4))
            })
        });
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert_eq!(requests(&h), 0, "3 s after the last input");
        assert!(copy_remote_shown(cx));
        click_on("vnc-copy-remote", cx);
        assert_eq!(requests(&h), 1);
        assert!(!copy_remote_shown(cx), "asked: the button goes");
    }

    /// Extended clipboard blocking test 24 (unencrypted route): without a copy chord the remote's text is not asked
    /// for, even right after input; right after a copy chord it is, and the answer is written.
    #[gpui::test]
    fn on_an_unencrypted_route_a_request_needs_a_copy_chord(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-plain");
        let (vnc, cx) = view(cx, &lab, entry(false));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.clipboard_for_test = Some(true)));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::NONE, &[1])]);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
        feed(&h, &vnc, cx, [up(Auth::None)]);
        caps(&h, &vnc, cx, 0);
        click(&vnc, cx);
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert_eq!(requests(&h), 0, "a click is not a copy chord");
        cx.simulate_keystrokes("ctrl-c");
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert_eq!(requests(&h), 1);
        feed(
            &h,
            &vnc,
            cx,
            [Event::CutText(
                RemoteText::from_utf8_wire("copied".as_bytes()).expect("text"),
            )],
        );
        assert_eq!(clipboard(cx).as_deref(), Some("copied"));
    }

    /// Extended clipboard blocking test 25: within rule A3 the remote's word asks once, with no button, and the
    /// answer (UTF-8) is written.
    #[gpui::test]
    fn available_within_a3_asks_once_and_the_answer_is_written(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-a3");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 0);
        set_clipboard(cx, "local");
        click(&vnc, cx);
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert_eq!(requests(&h), 1);
        assert!(!copy_remote_shown(cx));
        feed(
            &h,
            &vnc,
            cx,
            [Event::CutText(
                RemoteText::from_utf8_wire("Привет, 日本 🙂".as_bytes()).expect("text"),
            )],
        );
        assert_eq!(clipboard(cx).as_deref(), Some("Привет, 日本 🙂"));
        assert_eq!(requests(&h), 1);
    }

    /// Extended clipboard blocking test 26: the text a button pull asked for is written; once the pull expired (the
    /// notice says so), text the remote sends by itself outside rule A3 is held, not written.
    #[gpui::test]
    fn unsolicited_text_outside_a3_is_held_even_after_a_pull_expired(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-pull");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 0);
        set_clipboard(cx, "local");
        feed(&h, &vnc, cx, [AVAILABLE]);
        click_on("vnc-copy-remote", cx);
        assert_eq!(requests(&h), 1);
        feed(&h, &vnc, cx, [remote_copied(b"pulled")]);
        assert_eq!(clipboard(cx).as_deref(), Some("pulled"));
        assert_eq!(
            notice(&vnc, cx).as_deref(),
            Some("Remote text is on your clipboard.")
        );
        feed(&h, &vnc, cx, [AVAILABLE]);
        click_on("vnc-copy-remote", cx);
        assert_eq!(requests(&h), 2);
        cx.executor().advance_clock(Duration::from_secs(11));
        cx.run_until_parked();
        assert_eq!(notice(&vnc, cx).as_deref(), Some(PULL_UNANSWERED));
        feed(&h, &vnc, cx, [remote_copied(b"unsolicited")]);
        assert_eq!(clipboard(cx).as_deref(), Some("pulled"));
        assert_eq!(held(&vnc, cx).as_deref(), Some("unsolicited"));
    }

    /// Extended clipboard blocking test 27: a change without text ends the echo guard (text the remote copied, and
    /// text sent last) and the hold: the next paste of the same text sends it again.
    #[gpui::test]
    fn a_change_without_text_ends_the_echo_guard_and_the_hold(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-clear");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 65535);
        let cleared = || Event::RemoteClipboard(RemoteClip::NoText);
        click(&vnc, cx);
        // (a) The remote copied X (written), then cleared its clipboard: pasting X sends X.
        feed(&h, &vnc, cx, [remote_copied(b"x text")]);
        assert_eq!(clipboard(cx).as_deref(), Some("x text"));
        feed(&h, &vnc, cx, [cleared()]);
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(log(&h, n)[0], "text \"x text\"");
        // (b) X was sent last: not again, until the remote's clipboard changes.
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert!(!log(&h, n).iter().any(|l| l.starts_with("text")));
        feed(&h, &vnc, cx, [cleared()]);
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(log(&h, n)[0], "text \"x text\"");
        // (c) Held text goes with the change, and the button with it.
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        });
        feed(&h, &vnc, cx, [remote_copied(b"held")]);
        assert_eq!(held(&vnc, cx).as_deref(), Some("held"));
        feed(&h, &vnc, cx, [cleared()]);
        assert_eq!(held(&vnc, cx), None);
        assert!(!copy_remote_shown(cx));
    }

    /// Extended clipboard blocking test 28: Cyrillic needs the extended clipboard: without it the Latin-1 notice
    /// shows and the key is held back; with it the text goes in UTF-8 before the keys.
    #[gpui::test]
    fn cyrillic_goes_by_the_extended_clipboard_only(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-cyrillic");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        click(&vnc, cx);
        set_clipboard(cx, "Привет\r\nмир");
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        let got = log(&h, n);
        assert!(!got.iter().any(|l| l.starts_with("text")), "{got:?}");
        assert!(!got.contains(&CTRL_V[1].to_string()), "{got:?}");
        assert!(notice(&vnc, cx).is_some_and(|n| n.contains("Western European")));
        // Caps (the notify path: the helper picks how, the view sends extended text either way).
        caps(&h, &vnc, cx, 0);
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        let got = log(&h, n);
        assert_eq!(got[0], "text \"Привет\\nмир\"", "{got:?}");
        assert_eq!(&got[1..4], &CTRL_V[..3], "{got:?}");
        assert_eq!(wires(&h), [Wire::Extended]);
    }

    /// Extended clipboard blocking test 29: sending text drops the remote's "available" mark; a too-large copy and a
    /// lapsed offer say so (a lapsed offer's text is sent again on the next paste).
    #[gpui::test]
    fn sending_text_drops_the_mark_and_the_notices_show(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-notices");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 0);
        feed(&h, &vnc, cx, [AVAILABLE]);
        assert!(copy_remote_shown(cx));
        set_clipboard(cx, "mine");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
        cx.run_until_parked();
        assert_eq!(texts(&h), 1);
        assert!(!copy_remote_shown(cx), "the remote's clipboard is ours now");
        feed(&h, &vnc, cx, [Event::RemoteClipboard(RemoteClip::TooLarge)]);
        assert_eq!(notice(&vnc, cx).as_deref(), Some(REMOTE_TOO_LARGE));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
        assert_eq!(texts(&h), 2, "the remote's clipboard changed: sent again");
        feed(&h, &vnc, cx, [Event::ClipOfferLapsed]);
        assert_eq!(notice(&vnc, cx).as_deref(), Some(OFFER_LAPSED));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.send_clipboard(window, cx)));
        assert_eq!(texts(&h), 3, "never taken: sent again");
        assert_eq!(requests(&h), 0);
    }

    /// An offer withdrawn by a hide (`ClipOfferLapsed` while hidden) ends the echo guard
    /// without a notice: back in the tab, the same paste sends the text again.
    #[gpui::test]
    fn an_offer_withdrawn_by_a_hide_is_sent_again_on_the_next_paste(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-hide");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 0);
        click(&vnc, cx);
        set_clipboard(cx, "Привет");
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(log(&h, n)[0], "text \"Привет\"");
        show(&vnc, cx, false);
        cx.update(|_, cx| vnc.update(cx, |v, _| v.notice = None));
        feed(&h, &vnc, cx, [Event::ClipOfferLapsed]);
        assert_eq!(notice(&vnc, cx), None, "no notice while hidden");
        show(&vnc, cx, true);
        feed(&h, &vnc, cx, [Event::Refreshed { epoch: 1 }]);
        click(&vnc, cx);
        let n = h.sent.borrow().len();
        cx.simulate_keystrokes("ctrl-v");
        let got = log(&h, n);
        assert_eq!(got[0], "text \"Привет\"", "{got:?}");
        assert_eq!(texts(&h), 2);
    }

    /// A button pull answered with no text (or news without text after it) ends the pull
    /// with its notice; text arriving after that is not written as if asked for.
    #[gpui::test]
    fn a_pull_answered_without_text_says_so_and_ends(cx: &mut TestAppContext) {
        let lab = Lab::new("ext-pull-empty");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        caps(&h, &vnc, cx, 0);
        set_clipboard(cx, "local");
        feed(&h, &vnc, cx, [AVAILABLE]);
        click_on("vnc-copy-remote", cx);
        assert_eq!(requests(&h), 1);
        feed(&h, &vnc, cx, [Event::RemoteClipboard(RemoteClip::NoText)]);
        assert_eq!(notice(&vnc, cx).as_deref(), Some(PULL_UNANSWERED));
        assert!(cx.update(|_, cx| vnc.read(cx).pull.is_none()));
        feed(&h, &vnc, cx, [remote_copied(b"later")]);
        assert_eq!(clipboard(cx).as_deref(), Some("local"));
        assert_eq!(held(&vnc, cx).as_deref(), Some("later"));
    }

    #[gpui::test]
    fn the_first_click_captures_and_is_delivered_and_hover_is_not(cx: &mut TestAppContext) {
        let lab = Lab::new("first-click");
        let (vnc, cx) = connected(cx, &lab, false);
        let b = cx.update(|_, cx| vnc.read(cx).bounds.get());
        cx.simulate_mouse_move(b.center(), None, gpui::Modifiers::none());
        assert!(sent(&vnc, cx).is_empty(), "no pointer moves before capture");
        click(&vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).captured));
        let s = sent(&vnc, cx);
        assert!(
            s.iter()
                .any(|c| c.contains("Pointer") && c.contains("buttons: 1")),
            "{s:?}"
        );
        assert!(
            s.iter()
                .any(|c| c.contains("Pointer") && c.contains("buttons: 0")),
            "{s:?}"
        );
        let h = lab.helper(0);
        assert!(h.sent(|c| matches!(c, Command::Pointer { buttons: 1, .. })) > 0);
    }

    /// The two presses go through the strip's own button (review VNC-VIEW-R1 M7); View only is there for every tab.
    #[gpui::test]
    fn prod_opens_view_only_and_control_takes_two_presses_of_the_button(cx: &mut TestAppContext) {
        let lab = Lab::new("prod-control");
        let (vnc, cx) = connected(cx, &lab, true);
        click(&vnc, cx);
        assert!(
            !cx.update(|_, cx| vnc.read(cx).captured),
            "view-only: a click does not capture"
        );
        assert!(
            sent(&vnc, cx).is_empty(),
            "nothing reaches a view-only PROD desktop"
        );
        click_on("vnc-view-only", cx);
        assert!(
            cx.update(|_, cx| vnc.read(cx).view_only),
            "one press only arms"
        );
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).view_only_label()),
            "Press again to control"
        );
        click_on("vnc-view-only", cx);
        assert!(!cx.update(|_, cx| vnc.read(cx).view_only));
        click(&vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).captured));
    }

    #[gpui::test]
    fn view_only_is_one_press_away_on_any_tab(cx: &mut TestAppContext) {
        let lab = Lab::new("view-only");
        let (vnc, cx) = connected(cx, &lab, false);
        click_on("vnc-view-only", cx);
        assert!(cx.update(|_, cx| vnc.read(cx).view_only));
        click(&vnc, cx);
        assert!(!cx.update(|_, cx| vnc.read(cx).captured));
        click_on("vnc-view-only", cx);
        assert!(
            !cx.update(|_, cx| vnc.read(cx).view_only),
            "one press off outside PROD"
        );
    }

    /// The two presses go through the start card's Connect button, from the keyboard.
    #[gpui::test]
    fn a_prod_tab_waits_for_two_presses_of_connect_before_dialling(cx: &mut TestAppContext) {
        let lab = Lab::new("prod-start");
        let (vnc, cx) = view(cx, &lab, entry(true));
        show(&vnc, cx, true);
        assert!(
            matches!(phase(&vnc, cx), Phase::Start),
            "PROD never dials on show"
        );
        assert!(focused(&vnc, cx, 0), "Connect is the start card's default");
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Start), "one press arms");
        assert_eq!(lab.dialled(), 0);
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        assert_eq!(lab.dialled(), 1);
        assert_eq!(lab.request(0).allowed, allowed::TLS, "PROD: TLS only");
    }

    /// VNC-UI-R4 M1 / review VNC-VIEW-R1 minor 6: the pin, then the record, then the PROD arm, then the engine.
    #[gpui::test]
    fn connect_reads_the_pin_then_the_record_then_arms_then_starts_the_engine(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("order");
        let (vnc, cx) = view(cx, &lab, entry(true));
        show(&vnc, cx, true);
        let press = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| vnc.update(cx, |v, cx| v.start_pressed(window, cx)));
            cx.run_until_parked();
        };
        let armed =
            |cx: &mut VisualTestContext| cx.update(|_, cx| vnc.read(cx).is_armed(Armed::Connect));
        // Both files unreadable (folders in their place): the pin speaks first, nothing is armed.
        std::fs::create_dir(lab.pins()).unwrap();
        std::fs::create_dir(lab.records()).unwrap();
        press(cx);
        let body = match phase(&vnc, cx) {
            Phase::Ended { card, .. } => card.body,
            p => panic!("{p:?}"),
        };
        assert!(body.contains("trusted certificates"), "{body}");
        assert!(!armed(cx));
        std::fs::remove_dir(lab.pins()).unwrap();
        press(cx);
        let body = match phase(&vnc, cx) {
            Phase::Ended { card, .. } => card.body,
            p => panic!("{p:?}"),
        };
        assert!(body.contains("which VNC hosts used TLS"), "{body}");
        assert!(body.contains("every VNC host may connect without TLS again"));
        assert!(!armed(cx));
        assert_eq!(lab.asked.get(), 0, "no engine asked yet");
        // Readable files, no engine: the first press only arms; the engine is asked at the second.
        std::fs::remove_dir(lab.records()).unwrap();
        lab.engine.set(false);
        press(cx);
        assert!(armed(cx));
        assert_eq!(lab.asked.get(), 0);
        press(cx);
        assert_eq!(lab.asked.get(), 1);
        assert_eq!(ended_title(&vnc, cx), "VNC engine missing");
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).stop_count.get()),
            1,
            "Close only on PROD"
        );
        lab.engine.set(true);
        press(cx);
        press(cx);
        assert_eq!(lab.dialled(), 1);
    }

    /// Review VNC-VIEW-R1 B1: Cancel is the trust card's default; Enter pins nothing and dials nothing.
    #[gpui::test]
    fn enter_on_the_trust_card_cancels_and_trusts_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-enter");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertUntrusted(cert([3; 32])),
            ],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Trust(_)));
        assert!(focused(&vnc, cx, 0), "Cancel is focused");
        press_enter(cx);
        assert!(!lab.pins().exists(), "nothing was trusted");
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
        assert_eq!(lab.dialled(), 1, "no new attempt");
    }

    /// Review F2: a refusal below the policy (a TigerVNC lockout answering RFB 3.3) gets its own card; Reconnect is
    /// still TLS-only and nothing is written or removed.
    #[gpui::test]
    fn a_lockout_below_the_policy_keeps_the_session_tls_only(cx: &mut TestAppContext) {
        let lab = Lab::new("lockout");
        Records::open(&lab.records())
            .and_then(|mut r| r.record(None, "192.0.2.20", VNC_PORT, Word::Tls))
            .unwrap();
        let before = std::fs::read(lab.records()).unwrap();
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).allowed, allowed::TLS);
        let h = lab.helper(0);
        let mut n = [0u32; 10];
        n[0] = 1;
        n[1] = 3;
        let f = failed_frame(
            FailPhase::Negotiate,
            FailKind::Refused,
            n,
            b"Too many security failures",
        );
        feed(&h, &vnc, cx, [Event::decode(f[4], &f[5..]).unwrap()]);
        assert_eq!(ended_title(&vnc, cx), "The server refused the connection");
        assert!(focused(&vnc, cx, 0), "Reconnect is focused");
        press_enter(cx);
        assert_eq!(lab.dialled(), 2);
        assert_eq!(lab.request(1).allowed, allowed::TLS, "still TLS only");
        assert_eq!(
            std::fs::read(lab.records()).unwrap(),
            before,
            "record untouched"
        );
        assert!(!lab.pins().exists());
    }

    /// "Trust once" connects again pinned to exactly that certificate, TLS only, and writes no pin.
    #[gpui::test]
    fn trust_once_retries_pinned_and_saves_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-once");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertUntrusted(cert([3; 32])),
            ],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Trust(_)));
        cx.simulate_keystrokes("tab");
        assert!(focused(&vnc, cx, 1), "Tab reaches Trust once");
        press_enter(cx);
        assert_eq!(lab.dialled(), 2, "a new attempt");
        assert_eq!(lab.request(1).pin, Some([3; 32]));
        assert_eq!(lab.request(1).allowed & !allowed::TLS, 0, "TLS only");
        assert!(!lab.pins().exists(), "nothing was saved");
    }

    /// Review VNC-VIEW-R1 B1: the unencrypted card's Enter is Cancel; `Go` is never sent.
    #[gpui::test]
    fn enter_on_the_unencrypted_card_cancels_and_sends_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("plain-enter");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert!(focused(&vnc, cx, 0), "Cancel is focused");
        press_enter(cx);
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
        assert_eq!(h.sent(|c| matches!(c, Command::Go { .. })), 0);
        assert!(h.stopped.get());
    }

    /// Default focus per card (VNC-UI-R4) and Escape = Cancel (review VNC-VIEW-R1 minors 1, 2, 4).
    #[gpui::test]
    fn each_card_has_its_default_focus_and_escape_cancels(cx: &mut TestAppContext) {
        let lab = Lab::new("focus");
        let mut e = entry(false);
        e.user = Some("me".into());
        let (vnc, cx) = view(cx, &lab, e);
        show(&vnc, cx, true);
        // Connecting: the pane, so a bounced second Enter cancels nothing; Escape cancels.
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        assert!(cx.update(|window, cx| vnc.focus_handle(cx).is_focused(window)));
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_PLAIN),
                verified(),
                asks(CredentialKind::UserPassword),
            ],
        );
        // Password with the user name filled in: the password field.
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(password_focused(&vnc, cx));
        cx.simulate_keystrokes("escape");
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
        assert!(h.stopped.get());
        // Ended: Reconnect (and a non-PROD Reconnect dials).
        assert!(focused(&vnc, cx, 0));
        press_enter(cx);
        assert_eq!(lab.dialled(), 2);
        cx.simulate_keystrokes("escape");
        assert_eq!(
            ended_title(&vnc, cx),
            "Disconnected",
            "Escape while connecting"
        );
    }

    #[gpui::test]
    fn a_changed_certificate_focuses_disconnect_and_escape_leaves(cx: &mut TestAppContext) {
        let lab = Lab::new("changed");
        myxterm_tlstrust::pins::PinStore::open(&lab.pins())
            .and_then(|mut s| {
                s.insert_new(
                    myxterm_vnc::PIN_SCOPE,
                    "192.0.2.20",
                    VNC_PORT,
                    CertPin([1; 32]),
                )
            })
            .unwrap();
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).pin, Some([1; 32]));
        assert_eq!(lab.request(0).allowed, allowed::TLS, "a pin narrows to TLS");
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertChanged {
                    pinned: [1; 32],
                    presented: cert([2; 32]),
                },
            ],
        );
        assert!(matches!(phase(&vnc, cx), Phase::Changed { .. }));
        assert!(focused(&vnc, cx, 0));
        cx.simulate_keystrokes("escape");
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
    }

    /// Review VNC-VIEW-R1 M7: a `Go` the Sequence refuses ends with the policy card and nothing more is sent.
    #[gpui::test]
    fn a_refused_go_ends_with_the_policy_card(cx: &mut TestAppContext) {
        let lab = Lab::new("go-refused");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        // A second Go (a double press before the card redraws): the Sequence has nothing to proceed with.
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.go(cx);
                v.go(cx);
            })
        });
        match phase(&vnc, cx) {
            Phase::Ended { card, .. } => assert_eq!(card.kind, CardKind::Policy),
            p => panic!("{p:?}"),
        }
        assert_eq!(h.sent(|c| matches!(c, Command::Go { .. })), 1);
        assert!(h.stopped.get());
    }

    /// VNC-UI-R4 M5, review VNC-VIEW-R1 M2/M7: the server closes while the password card waits; the card stays,
    /// and submitting starts the same request again, which answers the unencrypted card and the password by
    /// itself once.
    #[gpui::test]
    fn the_password_card_outlives_the_server_and_its_answer_dials_again(cx: &mut TestAppContext) {
        let lab = Lab::new("outlive");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h0 = lab.helper(0);
        feed(&h0, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
        feed(&h0, &vnc, cx, [asks(CredentialKind::Password)]);
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(password_focused(&vnc, cx));
        cx.simulate_input("secret-longer");
        assert!(!password_empty(&vnc, cx));
        feed(&h0, &vnc, cx, [closed_under_card()]);
        exits(&h0, &vnc, cx);
        assert!(
            matches!(phase(&vnc, cx), Phase::Password(_)),
            "the card stays"
        );
        assert!(cx.update(|_, cx| vnc.read(cx).stopped_waiting.is_some()));
        assert!(!password_empty(&vnc, cx), "kept for the same question");
        press_enter(cx);
        assert_eq!(lab.dialled(), 2);
        assert_eq!(lab.request(1), lab.request(0), "the same request again");
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        assert!(
            matches!(phase(&vnc, cx), Phase::Connecting(_)),
            "no second card"
        );
        assert_eq!(h1.sent(|c| matches!(c, Command::Go { .. })), 1);
        feed(&h1, &vnc, cx, [asks(CredentialKind::Password)]);
        assert_eq!(h1.sent(|c| matches!(c, Command::Credentials { .. })), 1);
        feed(&h1, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
    }

    /// Review VNC-VIEW-R1 M2: the restarted attempt asks for X509Plain where the card answered X509Vnc: the password
    /// is wiped, never sent, and the card says why; a second stop in a row ends with the normal card.
    #[gpui::test]
    fn a_restart_that_asks_something_else_wipes_the_password(cx: &mut TestAppContext) {
        let lab = Lab::new("asks-else");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h0 = lab.helper(0);
        feed(&h0, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h0,
            &vnc,
            cx,
            [
                subtype(security::X509_VNC),
                verified(),
                asks(CredentialKind::Password),
            ],
        );
        cx.simulate_input("secret");
        feed(&h0, &vnc, cx, [closed_under_card()]);
        exits(&h0, &vnc, cx);
        press_enter(cx);
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h1,
            &vnc,
            cx,
            [
                subtype(security::X509_PLAIN),
                verified(),
                asks(CredentialKind::UserPassword),
            ],
        );
        assert!(matches!(
            phase(&vnc, cx),
            Phase::Password(CredentialKind::UserPassword)
        ));
        assert!(password_empty(&vnc, cx));
        assert_eq!(cx.update(|_, cx| vnc.read(cx).card_note), Some(ASKS_ELSE));
        assert_eq!(h1.sent(|c| matches!(c, Command::Credentials { .. })), 0);
        feed(&h1, &vnc, cx, [closed_under_card()]);
        assert_eq!(ended_title(&vnc, cx), "Connection closed");
    }

    /// VNC-UI-R4 M1, review VNC-VIEW-R1 M7: a live tab without TLS that becomes PROD ends with the policy card.
    #[gpui::test]
    fn becoming_prod_ends_a_live_unencrypted_tab(cx: &mut TestAppContext) {
        let lab = Lab::new("becomes-prod");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::NONE, &[1])]);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
        feed(&h, &vnc, cx, [up(Auth::None)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_environment(Some("prod".into()), cx)));
        cx.run_until_parked();
        match phase(&vnc, cx) {
            Phase::Ended { card, .. } => {
                let policy = policy::prod_unencrypted_card();
                assert_eq!((card.kind, &card.title), (policy.kind, &policy.title));
                assert_eq!(card.buttons, [Button::Close, Button::EditSession]);
                assert!(card.body.contains("now marked PROD"), "{}", card.body);
                assert!(card.body.ends_with(policy::PROD_WAY_OUT), "{}", card.body);
            }
            p => panic!("{p:?}"),
        }
        assert!(h.stopped.get());
        assert!(cx.update(|_, cx| vnc.read(cx).view_only));
        // Reconnect on PROD goes back to the start card (review VNC-VIEW-R1 M1).
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        assert!(matches!(phase(&vnc, cx), Phase::Start));
        assert_eq!(lab.dialled(), 1);
    }

    /// Review VNC-VIEW-R1 M3: "Connect without TLS…" never writes a record (no tick either), and a retry allows no
    /// more than the record read when it starts.
    #[gpui::test]
    fn connect_without_tls_writes_no_record_and_a_retry_takes_the_record_read_now(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("without-tls");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let no_x509 = |vnc: &Entity<VncView>, cx: &mut VisualTestContext, h: &Helper| {
            feed(h, vnc, cx, [offer(security::VENCRYPT, &[19, 2])]);
            feed(
                h,
                vnc,
                cx,
                [fail(FailPhase::Negotiate, FailKind::VeNCryptNoX509, 0)],
            );
            match phase(vnc, cx) {
                Phase::Ended { card, .. } => {
                    assert!(card.buttons.contains(&Button::ConnectWithoutTls))
                }
                p => panic!("{p:?}"),
            }
        };
        no_x509(&vnc, cx, &lab.helper(0));
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(lab.request(1).allowed, allowed::VNC_AUTH);
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::VNC_AUTH, &[19, 2])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert!(!cx.update(|_, cx| vnc.read(cx).tick_shown()), "no tick");
        // Even a ticked box (it is not shown) writes nothing.
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.plain_ok = true;
                v.submit_unencrypted(cx);
            })
        });
        feed(&h1, &vnc, cx, [asks(CredentialKind::Password)]);
        press_enter(cx);
        feed(&h1, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(lab.recorded(), None, "no plain-ok from this path");
        // Again, but another tab recorded TLS for the host before the press: nothing is left to allow.
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        cx.run_until_parked();
        no_x509(&vnc, cx, &lab.helper(2));
        lab.record(Word::Tls);
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(ended_title(&vnc, cx), "Not connected: TLS required");
        assert_eq!(lab.dialled(), 3);
    }

    /// Review VNC-VIEW-R1 M4: a tab hidden while it connects tells the server at `Connected`; shown again it waits
    /// for the picture, then takes input.
    #[gpui::test]
    fn a_tab_hidden_while_connecting_says_so_and_refreshes_when_shown(cx: &mut TestAppContext) {
        let lab = Lab::new("hidden");
        lab.record(Word::PlainOk);
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        show(&vnc, cx, false);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::NONE, &[1])]);
        feed(&h, &vnc, cx, [up(Auth::None)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(
            h.sent(|c| matches!(c, Command::Visible { shown: false, .. })),
            1
        );
        assert!(!cx.update(|_, cx| vnc.read(cx).refreshing()));
        show(&vnc, cx, true);
        assert_eq!(
            h.sent(|c| matches!(
                c,
                Command::Visible {
                    shown: true,
                    epoch: 1
                }
            )),
            1
        );
        assert!(cx.update(|_, cx| vnc.read(cx).refreshing()));
        assert!(!cx.update(|_, cx| vnc.read(cx).input_on()));
        feed(&h, &vnc, cx, [Event::Refreshed { epoch: 1 }]);
        assert!(!cx.update(|_, cx| vnc.read(cx).refreshing()));
        assert!(cx.update(|_, cx| vnc.read(cx).input_on()));
    }

    /// Review VNC-VIEW-R1 minor 8: an edited session reaches the open tab; Reconnect dials the new host, port and
    /// Require TLS, while the live attempt keeps the identity it dialled.
    #[gpui::test]
    fn reconnect_dials_the_edited_session(cx: &mut TestAppContext) {
        let lab = Lab::new("edited");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).allowed, allowed::ALL);
        let mut e = entry(false);
        e.name = "vnc lab 2".into();
        e.host = "192.0.2.21".into();
        e.port = Some(5901);
        e.desktop.require_tls = true;
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&e, None, cx)));
        assert_eq!(cx.update(|_, cx| vnc.read(cx).title()), "vnc lab 2");
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).address()),
            "192.0.2.20:5900",
            "the live attempt keeps its identity"
        );
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        press_enter(cx);
        let r = lab.request(1);
        assert_eq!((r.host.as_str(), r.port), ("192.0.2.21", 5901));
        assert_eq!(r.allowed, allowed::TLS);
    }

    /// The tunnel session the tests use: SSH to a documentation address.
    #[cfg(unix)]
    fn via_entry(prod: bool) -> Entry {
        Entry {
            id: "s-ssh".into(),
            name: "gateway".into(),
            kind: myxterm_sessions::Kind::Ssh,
            host: "198.51.100.7".into(),
            environment: prod.then(|| "prod".into()),
            ..Default::default()
        }
    }

    #[cfg(unix)]
    fn tunnelled(prod: bool) -> Entry {
        let mut e = entry(prod);
        e.desktop.tunnel_via = Some("s-ssh".into());
        e
    }

    #[cfg(unix)]
    fn limits(first_byte: Duration) -> Limits {
        Limits {
            first_byte,
            eof_exit: Duration::from_millis(200),
            goodbye: Duration::from_millis(100),
            stdin_grace: Duration::from_millis(100),
            term_grace: Duration::from_millis(200),
        }
    }

    /// A fake ssh: writes its arguments, one per line, and `END`, then runs `body` (sh).
    #[cfg(unix)]
    fn fake_ssh(lab: &Lab, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let argv = lab.dir.join("argv");
        let p = lab.dir.join("fake-ssh");
        std::fs::write(
            &p,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" >> '{a}'\necho END >> '{a}'\n{body}\n",
                a = argv.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// The arguments of every fake ssh started so far.
    #[cfg(unix)]
    fn ssh_runs(lab: &Lab) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(lab.dir.join("argv")).unwrap_or_default();
        let mut runs = vec![Vec::new()];
        for l in text.lines() {
            if l == "END" {
                runs.push(Vec::new());
            } else {
                runs.last_mut().unwrap().push(l.to_string());
            }
        }
        runs.pop();
        runs
    }

    /// Pumps until `f` holds (ssh and the tunnel's threads are real).
    #[cfg(unix)]
    fn until(
        vnc: &Entity<VncView>,
        cx: &mut VisualTestContext,
        what: &str,
        f: impl Fn(&VncView) -> bool,
    ) {
        for _ in 0..600 {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
            cx.run_until_parked();
            if cx.update(|_, cx| f(vnc.read(cx))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out: {what}");
    }

    /// A tab for `e` whose tunnel session is `via`, with a fake ssh running `body`.
    #[cfg(unix)]
    fn tunnel_view<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        e: Entry,
        via: Option<Entry>,
        body: &str,
        first_byte: Duration,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        // ssh and the tunnel's threads are real: their wake-ups come from other threads.
        cx.executor().allow_parking();
        let program = fake_ssh(lab, body);
        let (vnc, cx) = view(cx, lab, e.clone());
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.set_entry(&e, via.as_ref(), cx);
                v.set_ssh_for_test(program, limits(first_byte));
            })
        });
        (vnc, cx)
    }

    #[cfg(unix)]
    fn ended_card_of(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> (Card, Option<String>) {
        match phase(vnc, cx) {
            Phase::Ended { card, detail } => (card, detail),
            p => panic!("not ended: {p:?}"),
        }
    }

    /// Reviews VNC-TUNNEL-R1 M2, M4, M8 and §5: a PROD tunnel session makes the tab PROD; ssh starts only after the
    /// second press, then the helper with a relayed request that names no address; the card says the tunnel is
    /// opening and the close confirmation names the SSH server.
    #[cfg(unix)]
    #[gpui::test]
    fn a_tunnel_opens_after_the_prod_arm_and_the_helper_gets_no_address(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-open");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via_entry(true)),
            "exec cat > /dev/null",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        assert!(
            cx.update(|_, cx| vnc.read(cx).is_prod()),
            "its tunnel session is PROD"
        );
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).environment()),
            Some("prod".into())
        );
        assert!(
            matches!(phase(&vnc, cx), Phase::Start),
            "PROD never dials on show"
        );
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Start), "one press arms");
        assert_eq!(
            (lab.dialled(), ssh_runs(&lab).len()),
            (0, 0),
            "nothing before the arm"
        );
        press_enter(cx);
        assert_eq!(lab.dialled(), 1);
        let r = lab.request(0);
        assert_eq!(r.transport, Transport::Relay);
        assert_eq!(
            (r.host.as_str(), r.port, r.tls_name.as_str()),
            ("", 0, "192.0.2.20")
        );
        assert_eq!(
            r.allowed,
            allowed::TLS,
            "PROD past the SSH server: TLS only"
        );
        until(&vnc, cx, "ssh started", |_| ssh_runs(&lab).len() == 1);
        let argv = &ssh_runs(&lab)[0];
        assert_eq!(
            argv[argv.len() - 4..],
            ["-W", "192.0.2.20:5900", "--", "198.51.100.7"]
        );
        assert!(cx.update(|_, cx| vnc.read(cx).tunnel_opening()));
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).close_label()),
            "192.0.2.20:5900 through 198.51.100.7:22 (VNC)"
        );
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        assert!(
            lab.helper(0).stopped.get(),
            "the helper first, then ssh (M6)"
        );
        assert_eq!(ended_title(&vnc, cx), "Disconnected");
    }

    /// Reviews VNC-TUNNEL-R1 M9 and VNC-TUNNEL-R2 S4: a tunnel session that is gone, not SSH or behind a proxy
    /// starts nothing: no ssh, no helper.
    #[cfg(unix)]
    #[gpui::test]
    fn a_via_that_cant_carry_the_tunnel_starts_nothing(cx: &mut TestAppContext) {
        let mut not_ssh = via_entry(false);
        not_ssh.kind = myxterm_sessions::Kind::Rdp;
        let mut proxied = via_entry(false);
        proxied.ssh.proxy_command = vec!["nc".into(), "%h".into(), "%p".into()];
        for (name, via, why) in [
            ("gone", None, "no longer exists"),
            ("not-ssh", Some(not_ssh), "is not an SSH session"),
            ("proxied", Some(proxied), "goes through a proxy"),
        ] {
            let lab = Lab::new(&format!("via-{name}"));
            let (vnc, cx) = tunnel_view(
                cx,
                &lab,
                tunnelled(false),
                via,
                "exec cat > /dev/null",
                Duration::from_secs(30),
            );
            show(&vnc, cx, true);
            let (card, _) = ended_card_of(&vnc, cx);
            assert_eq!(card.title, "Tunnel can't be used", "{name}");
            assert!(card.body.contains(why), "{name}: {}", card.body);
            assert_eq!(card.buttons[0], Button::EditSession);
            assert_eq!((lab.dialled(), ssh_runs(&lab).len()), (0, 0), "{name}");
        }
    }

    /// Reviews VNC-TUNNEL-R2 S1, S3 and VNC-TUNNEL-R1 M10: ssh failing before any server byte is classified from
    /// its whole lines; its card replaces the helper's, which is stopped; ssh's words are only under Details.
    #[cfg(unix)]
    #[gpui::test]
    fn an_ssh_failure_before_any_byte_shows_its_card_and_ssh_words_only_under_details(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("tunnel-hostkey");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via_entry(false)),
            "echo 'Host key verification failed.' >&2\nexit 255",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        until(&vnc, cx, "the tunnel card", |v| {
            matches!(v.phase, Phase::Ended { .. })
        });
        let (card, detail) = ended_card_of(&vnc, cx);
        assert_eq!(card.title, "SSH host key not trusted yet");
        assert_eq!(card.buttons[0], Button::OpenSshSession);
        assert!(!card.body.contains("verification"));
        assert_eq!(detail.as_deref(), Some("Host key verification failed."));
        assert!(cx.update(|_, cx| vnc.read(cx).detail_from_ssh));
        assert!(lab.helper(0).stopped.get());
    }

    /// Review VNC-TUNNEL-R2 S1: ssh ending with status 0 before any server byte is the forward reaching nothing,
    /// never the helper's own card.
    #[cfg(unix)]
    #[gpui::test]
    fn status_0_without_a_byte_is_the_tunnel_reaching_no_vnc_server(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-nobyte");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via_entry(false)),
            "exit 0",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        until(&vnc, cx, "the tunnel card", |v| {
            matches!(v.phase, Phase::Ended { .. })
        });
        assert_eq!(ended_title(&vnc, cx), "The tunnel reached no VNC server");
        assert!(lab.helper(0).stopped.get());
    }

    /// Review VNC-TUNNEL-R2 S2: nothing through the tunnel in time ends the attempt with its own card.
    #[cfg(unix)]
    #[gpui::test]
    fn nothing_through_the_tunnel_in_time_is_no_answer(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-silent");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via_entry(false)),
            "exec sleep 30",
            Duration::from_millis(300),
        );
        show(&vnc, cx, true);
        until(&vnc, cx, "the timer", |v| {
            matches!(v.phase, Phase::Ended { .. })
        });
        assert_eq!(ended_title(&vnc, cx), "Nothing answered through the tunnel");
    }

    /// Review VNC-TUNNEL-R1 M4 and round 2 N1 of VNC-VIEW-R1: a session edited to use a tunnel never dials the
    /// host directly; Reconnect opens the tunnel, and a new ssh starts only once the old one is gone.
    #[cfg(unix)]
    #[gpui::test]
    fn reconnect_starts_a_new_ssh_only_after_the_old_one_is_gone(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-again");
        // Ignores TERM: only the KILL after the grace ends it.
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            entry(false),
            Some(via_entry(false)),
            "trap '' TERM\ncat > /dev/null\nsleep 5",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).transport, Transport::Tcp, "direct");
        let e = tunnelled(false);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&e, Some(&via_entry(false)), cx)));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        press_enter(cx);
        assert_eq!(lab.request(1).transport, Transport::Relay, "no direct dial");
        until(&vnc, cx, "the first ssh", |_| ssh_runs(&lab).len() == 1);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        press_enter(cx);
        assert!(
            cx.update(|_, cx| vnc.read(cx).pending.is_some()),
            "waits for the old ssh"
        );
        assert_eq!((lab.dialled(), ssh_runs(&lab).len()), (2, 1));
        until(&vnc, cx, "the second ssh", |_| ssh_runs(&lab).len() == 2);
        assert_eq!(lab.dialled(), 3);
        assert_eq!(lab.request(2).transport, Transport::Relay);
    }

    /// Review VNC-TUNNEL-GATE S4: where the tab can't use a jump host (here: an install the test calls portable),
    /// a tunnel session with one starts nothing: no ssh, no helper, the jump card. The same session elsewhere opens.
    #[cfg(unix)]
    #[gpui::test]
    fn a_jump_host_the_tab_cant_use_starts_nothing(cx: &mut TestAppContext) {
        let mut jumping = via_entry(false);
        jumping.jump = Some("203.0.113.9".into());
        for portable in [true, false] {
            let lab = Lab::new(&format!("via-jump-{portable}"));
            let (vnc, cx) = tunnel_view(
                cx,
                &lab,
                tunnelled(false),
                Some(jumping.clone()),
                "exec cat > /dev/null",
                Duration::from_secs(30),
            );
            cx.update(|_, cx| vnc.update(cx, |v, _| v.set_portable_for_test(portable)));
            show(&vnc, cx, true);
            if portable {
                let (card, _) = ended_card_of(&vnc, cx);
                assert_eq!(card.title, "Tunnel can't be used");
                assert!(
                    card.body
                        .contains("in a portable install can't use jump hosts"),
                    "{}",
                    card.body
                );
                assert_eq!((lab.dialled(), ssh_runs(&lab).len()), (0, 0));
            } else {
                assert_eq!(lab.dialled(), 1, "installed: the tunnel opens");
                until(&vnc, cx, "ssh started", |_| ssh_runs(&lab).len() == 1);
                cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
            }
        }
    }

    /// Ends the attempt on helper `h` with the "Connect without TLS" card (the server offers VeNCrypt without X.509).
    #[cfg(unix)]
    fn to_without_tls_card(h: &Helper, vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        feed(h, vnc, cx, [offer(security::VENCRYPT, &[19, 2])]);
        feed(
            h,
            vnc,
            cx,
            [fail(FailPhase::Negotiate, FailKind::VeNCryptNoX509, 0)],
        );
        let (card, _) = ended_card_of(vnc, cx);
        assert!(card.buttons.contains(&Button::ConnectWithoutTls));
    }

    #[cfg(unix)]
    fn assert_route_changed(vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        let (card, _) = ended_card_of(vnc, cx);
        assert_eq!(card.title, "The session was changed");
        assert_eq!(card.buttons, [Button::Reconnect, Button::Close]);
    }

    /// Review VNC-TUNNEL-GATE B6: a session given a tunnel while a retry card was open: the retry starts nothing (no
    /// direct dial, no ssh); Reconnect then opens the tunnel.
    #[cfg(unix)]
    #[gpui::test]
    fn a_retry_after_a_tunnel_was_added_starts_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("route-added");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            entry(false),
            None,
            "exec cat > /dev/null",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).transport, Transport::Tcp);
        to_without_tls_card(&lab.helper(0), &vnc, cx);
        let e = tunnelled(false);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&e, Some(&via_entry(false)), cx)));
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_route_changed(&vnc, cx);
        assert_eq!(
            (lab.dialled(), ssh_runs(&lab).len()),
            (1, 0),
            "nothing sent"
        );
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        assert_eq!(lab.request(1).transport, Transport::Relay);
        until(&vnc, cx, "ssh started", |_| ssh_runs(&lab).len() == 1);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
    }

    /// Review VNC-TUNNEL-GATE B6: the other way, a tunnel removed while a retry card was open: the retry dials
    /// nothing directly and starts no ssh. And whatever the entry says, a request whose transport disagrees with the
    /// tunnel is never spawned.
    #[cfg(unix)]
    #[gpui::test]
    fn a_retry_after_the_tunnel_was_removed_starts_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("route-removed");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via_entry(false)),
            "exec cat > /dev/null",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).transport, Transport::Relay);
        until(&vnc, cx, "ssh started", |_| ssh_runs(&lab).len() == 1);
        to_without_tls_card(&lab.helper(0), &vnc, cx);
        let direct = entry(false);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&direct, None, cx)));
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_route_changed(&vnc, cx);
        assert_eq!(
            (lab.dialled(), ssh_runs(&lab).len()),
            (1, 1),
            "nothing sent"
        );
        // Tunnelled again, but a retry carrying a direct request: refused before anything is spawned.
        let e = tunnelled(false);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(&e, Some(&via_entry(false)), cx)));
        let mut tcp = lab.request(0);
        tcp.transport = Transport::Tcp;
        tcp.host = "192.0.2.20".into();
        tcp.port = VNC_PORT;
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.start(Attempt::Trusting(tcp), window, cx)));
        cx.run_until_parked();
        assert_route_changed(&vnc, cx);
        assert_eq!(
            (lab.dialled(), ssh_runs(&lab).len()),
            (1, 1),
            "nothing sent"
        );
    }

    /// Review VNC-TUNNEL-GATE B3: closing a tunnelled tab asks the helper to disconnect, and what it sends on the
    /// way out (the key releases) still reaches the server through ssh before ssh's stdin closes.
    #[cfg(unix)]
    #[gpui::test]
    fn closing_the_tab_lets_the_helpers_last_bytes_through_ssh(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-drop");
        let typed = lab.dir.join("typed");
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via_entry(false)),
            &format!("printf R\nexec cat > '{}'", typed.display()),
            Duration::from_secs(30),
        );
        // A goodbye wait long enough for the test to play the helper.
        let program = lab.dir.join("fake-ssh");
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.set_ssh_for_test(
                    program,
                    Limits {
                        goodbye: Duration::from_secs(5),
                        ..limits(Duration::from_secs(30))
                    },
                )
            })
        });
        show(&vnc, cx, true);
        until(&vnc, cx, "the first server byte", |v| {
            v.tunnel.as_ref().is_some_and(|t| t.first_byte())
        });
        let relays = cx.update(|_, cx| vnc.read(cx).relays_for_test.clone());
        let relay = relays.borrow()[0].clone();
        let helper = lab.helper(0);
        assert!(!helper.stopped.get());
        // The tab closes: the window and the last handle go.
        // (The test platform keeps its active window, and so the view's input handler, until it is deactivated.)
        let weak = vnc.downgrade();
        drop(vnc);
        cx.deactivate_window();
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(weak.upgrade().is_none(), "the view was released");
        assert!(helper.stopped.get(), "the helper was asked to disconnect");
        // The helper's goodbye: the key releases, then its end.
        relay
            .wire()
            .event(myxterm_vnc::proto::WIRE.data_event, b"key-up")
            .unwrap();
        relay.wire().helper_gone();
        let deadline = Instant::now() + Duration::from_secs(5);
        while std::fs::read(&typed).unwrap_or_default() != b"key-up" {
            assert!(
                Instant::now() < deadline,
                "the key releases never reached ssh"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[gpui::test]
    fn a_card_focuses_its_first_button_and_tab_stays_on_it_details_included(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("tab-order");
        let (vnc, cx) = connected(cx, &lab, false);
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.ended_for_test(
                    ended_card("Disconnected", "x", &[Button::Reconnect, Button::Close]),
                    cx,
                );
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(focused(&vnc, cx, 0), "Reconnect is the default");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(focused(&vnc, cx, 1));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(focused(&vnc, cx, DETAILS), "Details is the last stop");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(focused(&vnc, cx, 0), "Tab wraps on the card");
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(true, window, cx)));
        assert!(focused(&vnc, cx, DETAILS));
    }

    #[gpui::test]
    fn the_release_chord_and_hiding_release_the_keyboard(cx: &mut TestAppContext) {
        let lab = Lab::new("release");
        let (vnc, cx) = connected(cx, &lab, false);
        click(&vnc, cx);
        sent(&vnc, cx);
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-;"
        } else {
            "ctrl-shift-space"
        });
        assert!(!cx.update(|_, cx| vnc.read(cx).captured));
        assert!(sent(&vnc, cx).iter().any(|c| c.contains("ReleaseAll")));
        click(&vnc, cx);
        let mut fb = myxterm_remote_display::Framebuffer::default();
        fb.resize(256, 256).expect("size");
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| {
                v.add_tile_for_test(
                    &fb,
                    Rect {
                        x: 0,
                        y: 0,
                        w: 256,
                        h: 256,
                    },
                );
                v.set_visible(false, window, cx);
            })
        });
        let v = cx.update(|_, cx| (vnc.read(cx).captured, vnc.read(cx).tiles.len()));
        assert_eq!(v, (false, 0), "hidden: released and no tiles kept");
    }

    /// Review VNC-TUNNEL-R1 B2: what the editor reads and forgets is per via. Two tunnels to the same target are two
    /// identities, the direct one is a third, and forgetting one leaves the others.
    #[test]
    fn tls_known_and_forget_are_per_via() {
        use myxterm_vnc::records::via_addr;
        let lab = Lab::new("per-via");
        let (recs, pins) = (lab.records(), lab.pins());
        let (a, b) = (via_addr("kvm-a.lab", 22), via_addr("kvm-b.lab", 2222));
        let known =
            |via: Option<&str>| tls_known_in(Some(&recs), Some(&pins), via, "127.0.0.1", 5900);
        for (via, sha) in [(&a, 1u8), (&b, 2)] {
            myxterm_tlstrust::pins::PinStore::open(&pins)
                .and_then(|mut s| {
                    s.insert_new(
                        &pin_scope(Some(via)).unwrap(),
                        "127.0.0.1",
                        5900,
                        CertPin([sha; 32]),
                    )
                })
                .unwrap();
            Records::open(&recs)
                .and_then(|mut r| r.record(Some(via), "127.0.0.1", 5900, Word::Tls))
                .unwrap();
        }
        for via in [&a, &b] {
            let k = known(Some(via));
            assert!(k.tls && k.pinned && !k.unreadable, "{via}");
        }
        assert!(!known(None).any(), "the direct identity is another one");
        assert!(
            !known(Some(&via_addr("kvm-a2.lab", 22))).any(),
            "an edited via host is a new identity"
        );
        assert!(
            known(Some("bad via")).unreadable,
            "a via that can't be keyed"
        );

        forget_tls_in(Some(&recs), Some(&pins), Some(&a), "127.0.0.1", 5900).unwrap();
        assert!(!known(Some(&a)).any());
        let k = known(Some(&b));
        assert!(k.tls && k.pinned, "the other tunnel keeps its own");
        assert!(
            forget_tls_in(Some(&recs), Some(&pins), Some("bad via"), "127.0.0.1", 5900).is_err()
        );
    }

    /// Review VNC-TUNNEL-R1 B2: a certificate trusted and a record written through a tunnel never narrow a direct
    /// tab to the same host and port, and the direct tab's trust is written under the direct scope only.
    #[gpui::test]
    fn a_tunnel_identity_never_applies_to_the_direct_tab(cx: &mut TestAppContext) {
        let lab = Lab::new("via-not-direct");
        let via = myxterm_vnc::records::via_addr("jump.lab", 22);
        myxterm_tlstrust::pins::PinStore::open(&lab.pins())
            .and_then(|mut s| {
                s.insert_new(
                    &pin_scope(Some(&via)).unwrap(),
                    "192.0.2.20",
                    VNC_PORT,
                    CertPin([3; 32]),
                )
            })
            .unwrap();
        Records::open(&lab.records())
            .and_then(|mut r| r.record(Some(&via), "192.0.2.20", VNC_PORT, Word::Tls))
            .unwrap();
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.request(0).pin, None);
        assert_eq!(lab.request(0).allowed, allowed::ALL);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).path), policy::Path::Direct);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).via.clone()), None);
    }

    // ---- Remember password (ADR-0014 point 9, amended 2026-12-13) ----

    type Keyring = Arc<std::sync::Mutex<crate::credentials_view::Store>>;

    /// The identity of `entry(..)` on the direct route.
    const DESK: &str = "vnc/192.0.2.20:5900";

    /// A credential store in memory (never the OS keychain), in the lab's folder.
    fn keyring(lab: &Lab) -> Keyring {
        let mem = Arc::new(myxterm_vault::MemoryStore::new());
        let s = myxterm_vault::CredentialStore::load(
            lab.dir.join("credentials.toml"),
            Box::new(mem) as Box<dyn myxterm_vault::SecretStore>,
        )
        .unwrap();
        Arc::new(std::sync::Mutex::new(s))
    }

    /// A VNC password already remembered for `identity`.
    fn remembered(keys: &Keyring, identity: &str, secret: &str, plain: bool) -> String {
        myxterm_vault::remember::Held::new_identity(
            myxterm_vault::Secret::from_slice(secret.as_bytes()),
            None,
            identity,
            "VNC vnc lab",
            plain,
        )
        .store(&mut *keys.lock().unwrap())
        .unwrap()
        .0
    }

    /// What the vault releases for `id` to `identity` (`None`: refused).
    fn released(keys: &Keyring, id: &str, identity: &str, encrypted: bool) -> Option<String> {
        let r = keys.lock().unwrap().release_identity(
            id,
            &myxterm_vault::IdentityDestination {
                identity,
                encrypted,
                prod: false,
            },
        );
        r.ok()
            .map(|r| String::from_utf8(r.secret.expose().to_vec()).unwrap())
    }

    /// A shown tab of `entry` reading saved passwords from `keys` (a saved session).
    fn keyed<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        entry: Entry,
        keys: &Keyring,
    ) -> (Entity<VncView>, &'a mut VisualTestContext) {
        let prod = entry.environment.is_some();
        let (vnc, cx) = view(cx, lab, entry);
        cx.update(|_, cx| vnc.update(cx, |v, _| v.set_keys_for_test(keys.clone(), true)));
        show(&vnc, cx, true);
        if prod {
            cx.update(|window, cx| {
                vnc.update(cx, |v, cx| v.start(Attempt::New { arm: false }, window, cx))
            });
            cx.run_until_parked();
        }
        (vnc, cx)
    }

    /// The session with saved credential `id`.
    fn with_credential(prod: bool, id: &str) -> Entry {
        Entry {
            credential: Some(id.to_string()),
            ..entry(prod)
        }
    }

    /// VeNCrypt X509Vnc with a certificate this computer trusts, then the password question.
    fn tls_asks(h: &Helper, vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        feed(h, vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            h,
            vnc,
            cx,
            [
                subtype(security::X509_VNC),
                verified(),
                asks(CredentialKind::Password),
            ],
        );
    }

    /// VNC authentication without TLS (the first-unencrypted card answered), then the password question.
    fn plain_asks(h: &Helper, vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        feed(h, vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        if matches!(phase(vnc, cx), Phase::Unencrypted) {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)));
        }
        feed(h, vnc, cx, [asks(CredentialKind::Password)]);
    }

    /// The passwords the view sent to helper `h`.
    fn passwords(h: &Helper) -> Vec<String> {
        h.sent
            .borrow()
            .iter()
            .filter_map(|c| match c {
                Command::Credentials { password, .. } => Some(password.expose().to_string()),
                _ => None,
            })
            .collect()
    }

    fn reconnect(vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        cx.run_until_parked();
    }

    fn holds(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> bool {
        cx.update(|_, cx| vnc.read(cx).held.is_some())
    }

    fn note(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| vnc.read(cx).saved_note.clone())
    }

    /// Blocking test 2 (the round trip): the scope string the tab builds is one the vault's grammar takes, for the
    /// direct and the tunnelled form, and a tunnel the grammar refuses gives none.
    #[test]
    fn the_password_scope_round_trips_through_the_vault_grammar() {
        for (via, host, port) in [
            (None, "192.0.2.20", 5900),
            (Some("bastion.example:22"), "127.0.0.1", 5900),
            (Some("[2001:db8::7]:2222"), "2001:db8::9", 5901),
            (None, "Desk.Example", 5901),
        ] {
            let s = password_scope(via, host, port).expect("a scope");
            assert!(myxterm_vault::valid_identity(&s), "{s}");
            assert_eq!(s, s.to_ascii_lowercase());
        }
        assert_eq!(
            password_scope(Some("bastion example:22"), "127.0.0.1", 5900),
            None
        );
    }

    /// Blocking test 4: the typed password is stored only after `Connected` of the attempt it was typed in; a wrong
    /// password, a closed connection, Cancel and a helper exit each store nothing and drop the held copy.
    #[gpui::test]
    fn a_remembered_password_is_stored_only_after_connected(cx: &mut TestAppContext) {
        let lab = Lab::new("remember-after");
        let keys = keyring(&lab);
        let (vnc, cx) = keyed(cx, &lab, entry(false), &keys);
        let submit = |vnc: &Entity<VncView>, cx: &mut VisualTestContext, pw: &str| {
            assert!(cx.update(|_, cx| vnc.read(cx).remember_tick_shown()));
            assert!(
                !cx.update(|_, cx| vnc.read(cx).remember),
                "unticked by default"
            );
            cx.simulate_input(pw);
            cx.update(|_, cx| vnc.update(cx, |v, _| v.remember = true));
            press_enter(cx);
            assert!(holds(vnc, cx));
        };
        // A wrong password.
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        submit(&vnc, cx, "pw-wrong");
        feed(
            &h,
            &vnc,
            cx,
            [fail(FailPhase::Auth, FailKind::AuthFailed, 0)],
        );
        assert!(!holds(&vnc, cx));
        // The connection closes after the answer.
        reconnect(&vnc, cx);
        let h = lab.helper(1);
        tls_asks(&h, &vnc, cx);
        submit(&vnc, cx, "pw-closed");
        feed(&h, &vnc, cx, [closed_under_card()]);
        assert!(!holds(&vnc, cx));
        // Cancel (Disconnect) while it signs in.
        reconnect(&vnc, cx);
        let h = lab.helper(2);
        tls_asks(&h, &vnc, cx);
        submit(&vnc, cx, "pw-cancel");
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        assert!(!holds(&vnc, cx));
        // The helper exits.
        reconnect(&vnc, cx);
        let h = lab.helper(3);
        tls_asks(&h, &vnc, cx);
        submit(&vnc, cx, "pw-exit");
        exits(&h, &vnc, cx);
        assert!(!holds(&vnc, cx));
        assert!(keys.lock().unwrap().list().is_empty(), "nothing stored");
        // Connected: stored for exactly this server, assigned to the session.
        reconnect(&vnc, cx);
        let h = lab.helper(4);
        tls_asks(&h, &vnc, cx);
        submit(&vnc, cx, "pw-good");
        feed(&h, &vnc, cx, [up(Auth::X509Vnc)]);
        let list: Vec<String> = keys
            .lock()
            .unwrap()
            .list()
            .iter()
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(list.len(), 1);
        assert_eq!(
            released(&keys, &list[0], DESK, true).as_deref(),
            Some("pw-good")
        );
        assert_eq!(released(&keys, &list[0], "vnc/192.0.2.20:5901", true), None);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).entry.credential.clone()),
            Some(list[0].clone())
        );
        let (text, failed) = cx
            .update(|_, cx| vnc.read(cx).notice.clone())
            .expect("notice");
        assert!(!failed && !text.contains("192.0.2.20"), "{text}");
        assert!(!holds(&vnc, cx));
    }

    /// Blocking test 5: on an unencrypted route the first tick alone stores nothing; both ticks store the password
    /// with "may be sent unencrypted"; a password saved without it is refused by the vault there and the card shows.
    #[gpui::test]
    fn an_unencrypted_route_needs_both_ticks(cx: &mut TestAppContext) {
        let lab = Lab::new("remember-plain");
        let keys = keyring(&lab);
        let (vnc, cx) = keyed(cx, &lab, entry(false), &keys);
        let h = lab.helper(0);
        plain_asks(&h, &vnc, cx);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).remember_offer),
            Remember::Offered { encrypted: false }
        );
        assert!(cx.update(|_, cx| vnc.read(cx).plain_tick_shown()));
        // The second tick follows the first: unticking Remember unticks it.
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.remember = true;
                v.remember_plain = true;
            })
        });
        assert_eq!(cx.update(|_, cx| vnc.read(cx).card_stops(cx).len()), 5);
        cx.simulate_input("pw-plain");
        cx.update(|_, cx| vnc.update(cx, |v, _| v.remember_plain = false));
        press_enter(cx);
        assert!(!holds(&vnc, cx), "Remember alone holds nothing");
        feed(&h, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(keys.lock().unwrap().list().is_empty());
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        reconnect(&vnc, cx);
        let h = lab.helper(1);
        plain_asks(&h, &vnc, cx);
        cx.simulate_input("pw-plain");
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.remember = true;
                v.remember_plain = true;
            })
        });
        press_enter(cx);
        feed(&h, &vnc, cx, [up(Auth::VncAuth)]);
        let id = keys.lock().unwrap().list()[0].id.clone();
        assert_eq!(
            released(&keys, &id, DESK, false).as_deref(),
            Some("pw-plain")
        );

        // Saved without the flag: the vault refuses it on this route, and the card asks.
        let lab2 = Lab::new("remember-plain-2");
        let other = keyring(&lab2);
        let id = remembered(&other, DESK, "pw-tls-only", false);
        let (vnc, cx) = keyed(&mut cx.cx, &lab2, with_credential(false, &id), &other);
        let h = lab2.helper(0);
        plain_asks(&h, &vnc, cx);
        assert!(passwords(&h).is_empty());
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(note(&vnc, cx).is_some_and(|n| n.contains("isn't encrypted")));
    }

    /// Blocking test 6: the saved password answers the attempt's question once, by itself; a second question in the
    /// same attempt shows the card, and a release that comes back for another attempt or question is never sent.
    #[gpui::test]
    fn the_saved_password_answers_once_per_attempt(cx: &mut TestAppContext) {
        let lab = Lab::new("auto-once");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", false);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        assert_eq!(passwords(&h), ["pw-saved"]);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).auto_sent),
            Some(cx.update(|_, cx| vnc.read(cx).attempt))
        );
        // Asked again in this attempt: the card, no second release.
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.phase = Phase::Password(CredentialKind::Password);
                v.ask_saved(CredentialKind::Password, 9, cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::None);
        assert!(cx.update(|_, cx| vnc.read(cx).saved_row().is_none()));
        assert_eq!(passwords(&h).len(), 1);
        // A release for an earlier attempt or another question is dropped.
        let attempt = cx.update(|_, cx| vnc.read(cx).attempt);
        for (a, nonce) in [(attempt - 1, 9), (attempt, 8)] {
            let r = keys.lock().unwrap().release_identity(
                &id,
                &myxterm_vault::IdentityDestination {
                    identity: DESK,
                    encrypted: true,
                    prod: false,
                },
            );
            cx.update(|_, cx| {
                vnc.update(cx, |v, cx| {
                    v.phase = Phase::Connecting(Stage::Authenticating);
                    v.saved_released(
                        a,
                        nonce,
                        CredentialKind::Password,
                        "VNC vnc lab",
                        r,
                        None,
                        cx,
                    )
                })
            });
        }
        assert_eq!(passwords(&h).len(), 1);
    }

    /// Blocking test 7: remembered under TLS, the next attempt is plain direct: nothing released, the card shows.
    #[gpui::test]
    fn a_password_remembered_under_tls_is_not_sent_on_a_plain_route(cx: &mut TestAppContext) {
        let lab = Lab::new("downgrade");
        let keys = keyring(&lab);
        let (vnc, cx) = keyed(cx, &lab, entry(false), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        cx.simulate_input("pw-tls");
        cx.update(|_, cx| vnc.update(cx, |v, _| v.remember = true));
        press_enter(cx);
        feed(&h, &vnc, cx, [up(Auth::X509Vnc)]);
        assert_eq!(keys.lock().unwrap().list().len(), 1);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        // The TLS record is gone (another computer, a reset): the server now offers only VNC auth.
        std::fs::remove_file(lab.records()).unwrap();
        reconnect(&vnc, cx);
        let h = lab.helper(1);
        plain_asks(&h, &vnc, cx);
        assert!(passwords(&h).is_empty(), "never sent without TLS");
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(note(&vnc, cx).is_some());
        assert!(password_focused(&vnc, cx));
    }

    /// The tab's first attempt meets an unknown certificate and the user picks "Trust once"; the second attempt
    /// asks for the password. Returns the second helper.
    fn trusted_once(lab: &Lab, vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> Rc<Helper> {
        let first = lab.dialled() - 1;
        let h = lab.helper(first);
        feed(&h, vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::CertUntrusted(cert([3; 32])),
            ],
        );
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.trust(false, window, cx)));
        cx.run_until_parked();
        let h = lab.helper(first + 1);
        feed(&h, vnc, cx, [offer(security::VENCRYPT, &[19])]);
        feed(
            &h,
            vnc,
            cx,
            [
                subtype(security::X509_VNC),
                Event::TlsVerified { sha256: [3; 32] },
                asks(CredentialKind::Password),
            ],
        );
        h
    }

    /// Blocking test 8: after "Trust once" the card has no Remember tick; a saved password shows ticked and is sent
    /// only on Sign in, and only as the route without TLS allows: on a direct route a credential marked "May be
    /// sent unencrypted" is sent.
    #[gpui::test]
    fn trust_once_offers_no_tick_and_sends_only_on_sign_in(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-once");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", true);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = trusted_once(&lab, &vnc, cx);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).remember_offer),
            Remember::TrustOnce {
                release: Some(false)
            }
        );
        assert!(!cx.update(|_, cx| vnc.read(cx).remember_tick_shown()));
        assert!(cx.update(|_, cx| vnc.read(cx).using_saved()));
        assert!(passwords(&h).is_empty(), "nothing before Sign in");
        assert!(focused(&vnc, cx, 0), "Sign in is focused");
        press_enter(cx);
        assert_eq!(passwords(&h), ["pw-saved"]);
        // A second question in the same attempt: no row again (sent on a press counts as answered).
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.phase = Phase::Password(CredentialKind::Password);
                v.ask_saved(CredentialKind::Password, 9, cx);
            })
        });
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::None);
        assert_eq!(passwords(&h).len(), 1);
    }

    /// Blocking test 8, the other half: a once-trusted certificate authenticates nobody, so a password saved without
    /// "May be sent unencrypted" is not sent on a direct route even on Sign in, and PROD shows no row at all; the
    /// card says why.
    #[gpui::test]
    fn trust_once_never_sends_an_unflagged_password_on_a_direct_route(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-once-unflagged");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", false);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = trusted_once(&lab, &vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).using_saved()));
        press_enter(cx);
        assert!(passwords(&h).is_empty(), "the vault refuses it");
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert_eq!(note(&vnc, cx), Some(trust_once_text("VNC vnc lab")));
        assert!(password_focused(&vnc, cx));

        let lab = Lab::new("trust-once-prod");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", true);
        let (vnc, cx) = keyed(&mut cx.cx, &lab, with_credential(true, &id), &keys);
        let h = trusted_once(&lab, &vnc, cx);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).remember_offer),
            Remember::TrustOnce { release: None }
        );
        assert!(cx.update(|_, cx| vnc.read(cx).saved_row().is_none()));
        assert_eq!(note(&vnc, cx), Some(trust_once_text("VNC vnc lab")));
        assert!(passwords(&h).is_empty());
    }

    /// Review B2: with a refused mark, "Trust once" and a plain route whose credential lacks "May be sent
    /// unencrypted" show no Update tick and hold nothing; the old secret still answers its own identity.
    #[gpui::test]
    fn a_refused_password_is_not_updated_where_remember_stores_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("refused-trust-once");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-old", false);
        crate::ssh_tab::mark_rejected(&id);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = trusted_once(&lab, &vnc, cx);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::Refused);
        assert!(!cx.update(|_, cx| vnc.read(cx).remember_tick_shown()));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.update_saved = true));
        cx.simulate_input("pw-new");
        press_enter(cx);
        assert_eq!(passwords(&h), ["pw-new"]);
        assert!(!holds(&vnc, cx), "nothing held");
        feed(&h, &vnc, cx, [up(Auth::X509Vnc)]);
        assert_eq!(keys.lock().unwrap().list().len(), 1);
        crate::ssh_tab::clear_rejected(&id);
        assert_eq!(released(&keys, &id, DESK, true).as_deref(), Some("pw-old"));

        let lab = Lab::new("refused-plain");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-old", false);
        crate::ssh_tab::mark_rejected(&id);
        let (vnc, cx) = keyed(&mut cx.cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(0);
        plain_asks(&h, &vnc, cx);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::Refused);
        assert!(!cx.update(|_, cx| vnc.read(cx).remember_tick_shown()));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.update_saved = true));
        cx.simulate_input("pw-new");
        press_enter(cx);
        assert!(!holds(&vnc, cx), "nothing held");
        feed(&h, &vnc, cx, [up(Auth::VncAuth)]);
        crate::ssh_tab::clear_rejected(&id);
        assert_eq!(keys.lock().unwrap().list().len(), 1);
        assert_eq!(released(&keys, &id, DESK, true).as_deref(), Some("pw-old"));
    }

    /// Review N3: the card outlived the server and its answer restarts the attempt, but the saved password's
    /// standing changed meanwhile (updated in another tab): the new attempt decides again instead of sending what
    /// the old card chose.
    #[gpui::test]
    fn a_restarted_attempt_decides_the_saved_password_again(cx: &mut TestAppContext) {
        let lab = Lab::new("restart-saved");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", false);
        crate::ssh_tab::mark_rejected(&id);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h0 = lab.helper(0);
        tls_asks(&h0, &vnc, cx);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::Refused);
        cx.simulate_input("pw-typed");
        feed(&h0, &vnc, cx, [closed_under_card()]);
        exits(&h0, &vnc, cx);
        crate::ssh_tab::clear_rejected(&id);
        press_enter(cx);
        let h1 = lab.helper(1);
        tls_asks(&h1, &vnc, cx);
        assert_eq!(
            passwords(&h1),
            ["pw-saved"],
            "the new decision: sent by itself"
        );
    }

    /// Review N4: Remember on a session that already has a password for this identity updates it (no second
    /// credential); one saved without "May be sent unencrypted", remembered again with it on a plain route, is
    /// replaced by a new one and removed.
    #[gpui::test]
    fn remember_with_a_saved_password_updates_it_instead_of_adding_one(cx: &mut TestAppContext) {
        let lab = Lab::new("remember-update");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-old", false);
        // PROD shows the saved row: untick it, type a new password, Remember.
        let (vnc, cx) = keyed(cx, &lab, with_credential(true, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).using_saved()));
        cx.update(|window, cx| {
            vnc.update(cx, |v, _| {
                v.use_saved = false;
                v.remember = true;
            });
            let f = vnc.read(cx).password.read(cx).focus_handle(cx);
            window.focus(&f, cx);
        });
        assert!(cx.update(|_, cx| vnc.read(cx).remember_tick_shown()));
        cx.simulate_input("pw-new");
        press_enter(cx);
        assert_eq!(passwords(&h), ["pw-new"]);
        feed(&h, &vnc, cx, [up(Auth::X509Vnc)]);
        let list: Vec<String> = keys
            .lock()
            .unwrap()
            .list()
            .iter()
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(list, std::slice::from_ref(&id), "the same credential");
        assert_eq!(released(&keys, &id, DESK, true).as_deref(), Some("pw-new"));

        // Off PROD on a plain route the vault refuses this TLS-only password; Remember with both ticks replaces it.
        std::fs::remove_file(lab.records()).ok();
        let (vnc, cx) = keyed(&mut cx.cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(lab.dialled() - 1);
        plain_asks(&h, &vnc, cx);
        assert!(passwords(&h).is_empty());
        assert!(note(&vnc, cx).is_some());
        cx.simulate_input("pw-plain");
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.remember = true;
                v.remember_plain = true;
            })
        });
        press_enter(cx);
        feed(&h, &vnc, cx, [up(Auth::VncAuth)]);
        let list: Vec<String> = keys
            .lock()
            .unwrap()
            .list()
            .iter()
            .map(|r| r.id.clone())
            .collect();
        assert_eq!(list.len(), 1, "the old one is removed");
        assert_ne!(list[0], id);
        assert_eq!(
            released(&keys, &list[0], DESK, false).as_deref(),
            Some("pw-plain")
        );
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).entry.credential.clone()),
            Some(list[0].clone())
        );
    }

    /// Blocking test 9: on PROD the saved password is sent only on Sign in; refused, "Update" starts unticked.
    #[gpui::test]
    fn prod_sends_the_saved_password_only_on_sign_in(cx: &mut TestAppContext) {
        let lab = Lab::new("prod-saved");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", false);
        let (vnc, cx) = keyed(cx, &lab, with_credential(true, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(passwords(&h).is_empty());
        assert!(cx.update(|_, cx| vnc.read(cx).using_saved()));
        assert!(focused(&vnc, cx, 0), "Sign in is focused");
        press_enter(cx);
        assert_eq!(passwords(&h), ["pw-saved"]);
        feed(
            &h,
            &vnc,
            cx,
            [fail(FailPhase::Auth, FailKind::AuthFailed, 0)],
        );
        reconnect(&vnc, cx);
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.start(Attempt::New { arm: false }, window, cx))
        });
        cx.run_until_parked();
        let h = lab.helper(lab.dialled() - 1);
        tls_asks(&h, &vnc, cx);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::Refused);
        assert!(cx.update(|_, cx| vnc.read(cx).remember_tick_shown()));
        assert!(
            !cx.update(|_, cx| vnc.read(cx).update_saved),
            "unticked on PROD"
        );
        crate::ssh_tab::clear_rejected(&id);
    }

    /// Blocking test 10: the server refuses the saved password: no further attempt, the mark is set, the ended
    /// card has Reconnect (focused), Forget and Close. A lockout and a dropped connection set no mark.
    #[gpui::test]
    fn a_refused_saved_password_is_never_retried(cx: &mut TestAppContext) {
        let lab = Lab::new("refused");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-saved", false);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        assert_eq!(passwords(&h).len(), 1);
        feed(
            &h,
            &vnc,
            cx,
            [fail(FailPhase::Auth, FailKind::AuthFailed, 0)],
        );
        assert_eq!(lab.dialled(), 1, "no second attempt");
        assert!(crate::ssh_tab::is_rejected(&id));
        match phase(&vnc, cx) {
            Phase::Ended { card, .. } => {
                assert!(
                    card.title.contains("refused the saved password"),
                    "{}",
                    card.title
                );
                assert_eq!(
                    card.buttons,
                    [
                        Button::Reconnect,
                        Button::ForgetSavedPassword,
                        Button::Close
                    ]
                );
            }
            p => panic!("{p:?}"),
        }
        assert!(focused(&vnc, cx, 0), "Reconnect is focused");
        // Reconnect: the card with the refused line and Update (ticked off PROD), nothing sent.
        press_enter(cx);
        let h = lab.helper(1);
        tls_asks(&h, &vnc, cx);
        assert!(passwords(&h).is_empty());
        assert_eq!(cx.update(|_, cx| vnc.read(cx).saved_use), SavedUse::Refused);
        assert!(cx.update(|_, cx| vnc.read(cx).update_saved));
        crate::ssh_tab::clear_rejected(&id);

        for (n0, kind) in [
            (1, FailKind::AuthFailed),
            (3, FailKind::ClosedBeforeConnected),
        ] {
            let lab = Lab::new(&format!("refused-{n0}"));
            let keys = keyring(&lab);
            let id = remembered(&keys, DESK, "pw-saved", false);
            let (vnc, cx) = keyed(&mut cx.cx, &lab, with_credential(false, &id), &keys);
            let h = lab.helper(0);
            tls_asks(&h, &vnc, cx);
            feed(&h, &vnc, cx, [fail(FailPhase::Auth, kind, n0)]);
            assert!(!crate::ssh_tab::is_rejected(&id), "{kind:?} {n0}");
            assert!(!ended_title(&vnc, cx).contains("saved password"));
        }
    }

    /// Blocking test 11 (the tab): "Update the saved password" replaces the refused credential in place after the
    /// sign-in: same id, no second credential, the mark cleared.
    #[gpui::test]
    fn an_update_replaces_the_refused_saved_password(cx: &mut TestAppContext) {
        let lab = Lab::new("update");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "pw-old", false);
        crate::ssh_tab::mark_rejected(&id);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        assert!(passwords(&h).is_empty());
        cx.simulate_input("pw-new");
        press_enter(cx);
        assert_eq!(passwords(&h), ["pw-new"]);
        feed(&h, &vnc, cx, [up(Auth::X509Vnc)]);
        assert_eq!(keys.lock().unwrap().list().len(), 1, "nothing created");
        assert!(!crate::ssh_tab::is_rejected(&id));
        assert_eq!(released(&keys, &id, DESK, true).as_deref(), Some("pw-new"));
    }

    /// Blocking test 12: Forget unassigns when another session uses the password and reports none left otherwise;
    /// the sessions file never holds the secret; the ended card loses its Forget button.
    #[gpui::test]
    fn forget_unassigns_a_shared_password_and_the_file_never_holds_it(cx: &mut TestAppContext) {
        let lab = Lab::new("forget");
        let keys = keyring(&lab);
        let id = remembered(&keys, DESK, "canary-pw-6b1f", false);
        let mut store = myxterm_sessions::Store::load(lab.dir.join("sessions.toml")).unwrap();
        let one = store.add(with_credential(false, &id)).unwrap();
        let two = store.add(with_credential(false, &id)).unwrap();
        assert_eq!(unassign_credential(&mut store, &one, &id), Ok(1));
        assert_eq!(store.get(&one).unwrap().credential, None);
        assert_eq!(unassign_credential(&mut store, &two, &id), Ok(0));
        let file = std::fs::read_to_string(lab.dir.join("sessions.toml")).unwrap();
        assert!(!file.contains("canary-pw-6b1f"));
        assert!(forgot_text("VNC lab", 0, "Keychain").contains("removed from the Keychain"));
        assert!(forgot_text("VNC lab", 1, "Keychain").contains("1 other session still uses it"));
        assert!(forgot_text("VNC lab", 2, "Keychain").contains("2 other sessions still use it"));

        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        feed(
            &h,
            &vnc,
            cx,
            [fail(FailPhase::Auth, FailKind::AuthFailed, 0)],
        );
        let events = Rc::new(RefCell::new(Vec::new()));
        let seen = events.clone();
        cx.update(|_, cx| {
            cx.subscribe(&vnc, move |_, e: &VncEvent, _| {
                if let VncEvent::ForgetSavedPassword { credential, .. } = e {
                    seen.borrow_mut().push(credential.clone());
                }
            })
            .detach()
        });
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ForgetSavedPassword, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(events.borrow().as_slice(), std::slice::from_ref(&id));
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.forgot(forgot_text("VNC lab", 0, "Keychain"), true, false, cx)
            })
        });
        match phase(&vnc, cx) {
            Phase::Ended { card, .. } => {
                assert_eq!(card.buttons, [Button::Reconnect, Button::Close]);
                assert!(card.body.contains("removed"));
            }
            p => panic!("{p:?}"),
        }
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).entry.credential.clone()),
            None
        );
        crate::ssh_tab::clear_rejected(&id);
    }

    /// Blocking test 13: the session's host, port or tunnel changed: nothing released, the "belongs to another
    /// address" note shows (from the cached record, or from the vault's own check).
    #[gpui::test]
    fn a_saved_password_for_another_address_is_not_used(cx: &mut TestAppContext) {
        let lab = Lab::new("other-address");
        let keys = keyring(&lab);
        let id = remembered(&keys, "vnc/192.0.2.20:5901", "pw-saved", false);
        let (vnc, cx) = keyed(cx, &lab, with_credential(false, &id), &keys);
        let h = lab.helper(0);
        tls_asks(&h, &vnc, cx);
        assert!(passwords(&h).is_empty());
        assert!(note(&vnc, cx).is_some_and(|n| n.contains("belongs to another address")));
        // Known from the record read in this run: not even asked of the vault.
        let details = keys.lock().unwrap().details(&id).unwrap();
        crate::vault_io::remember_details(&details);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        reconnect(&vnc, cx);
        let h = lab.helper(1);
        tls_asks(&h, &vnc, cx);
        assert_eq!(
            cx.update(|_, cx| vnc.read(cx).saved_use),
            SavedUse::OtherIdentity
        );
        assert!(passwords(&h).is_empty());
        crate::vault_io::forget_details(&id);
    }

    /// Blocking test 14 (the app side): the held password's Debug, the notices and the cards never carry the
    /// password or the scope string, and the view has no logging at all.
    #[test]
    fn the_password_and_its_scope_are_never_shown_or_logged() {
        let hold = Hold::Remember(Remember_ {
            secret: myxterm_vault::Secret::from_slice(b"pw-6b1f"),
            user: None,
            identity: "vnc@bastion.example:22/127.0.0.1:5900".into(),
            label: "VNC lab".into(),
            encrypted: true,
            prod: false,
            existing: Some(("c-1".into(), "VNC lab".into())),
        });
        let update = Hold::Update(myxterm_vault::remember::HeldUpdate::new_identity(
            "c-1",
            "VNC lab",
            "vnc@bastion.example:22/127.0.0.1:5900",
            myxterm_vault::Secret::from_slice(b"pw-6b1f"),
            true,
            false,
        ));
        for shown in [format!("{hold:?}"), format!("{update:?}")] {
            assert!(
                !shown.contains("pw-6b1f") && !shown.contains("bastion"),
                "{shown}"
            );
        }
        let card = policy::saved_refused_card("192.0.2.20:5900");
        for text in [
            card.body,
            other_identity_text("VNC lab"),
            saved_error_text(
                &myxterm_vault::Error::NotThisIdentity { id: "c-1".into() },
                "VNC lab",
                false,
            ),
            trust_once_text("VNC lab"),
            not_removed_text("VNC lab", "Keychain", "locked"),
            forgot_text("VNC lab", 0, "Keychain"),
        ] {
            assert!(!text.contains("vnc/") && !text.contains("vnc@"), "{text}");
        }
        let src = include_str!("vnc_view.rs");
        for mac in ["log", "tracing", "eprintln", "println", "dbg"] {
            for form in [format!("{mac}::"), format!("{mac}!(")] {
                assert_eq!(src.matches(&form).count(), 0, "{form}");
            }
        }
    }

    /// The label of a remembered password: "VNC <session>", never doubled.
    #[test]
    fn the_label_names_the_session_once() {
        assert_eq!(credential_label("desk"), "VNC desk");
        assert_eq!(credential_label("VNC desk"), "VNC desk");
        assert_eq!(credential_label("vnc-lab"), "vnc-lab");
        assert_eq!(credential_label("vncserver"), "VNC vncserver");
    }
}
