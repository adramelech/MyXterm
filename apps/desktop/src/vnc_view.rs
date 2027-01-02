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

mod clip;
mod keep;
mod zoom;

use crate::remote_view::capture::{is_release_chord, mods, os_reserved, plain_tab};
use crate::remote_view::chrome::{self, strip_button};
use crate::remote_view::sign_in::{self, Around, SignInEvent, SshSignIn};
#[cfg(test)]
use crate::remote_view::tiles::tile_image;
use crate::remote_view::tiles::{self, Tile};
use crate::secure_input::SecureInput;
use crate::ssh_inside::{self, How, NotStarted};
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::vnc_console::{ConsoleLink, End, Screen};
use crate::workspace::{ButtonKind, Workspace, keeps_prod};
use gpui::{
    App, Bounds, ClickEvent, Context, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, KeyDownEvent, KeyUpEvent, KeyboardButton, Keystroke,
    ModifiersChangedEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    RenderImage, Role, ScrollDelta, ScrollEvent, Subscription, Task, Toggled, UTF16Selection,
    Window, canvas, div, prelude::*, px, size as gsize,
};
use myxterm_l10n::tr;
use myxterm_remote_display::framebuffer::Rect;
use myxterm_remote_display::supervisor::Update;
use myxterm_sessions::{Entry, VNC_PORT};
use myxterm_tlstrust::{CertInfo, CertPin};
use myxterm_tunnels::stdio::StdioChild;
use myxterm_tunnels::stdio::relay::{Limits, RelayTunnel};
use myxterm_vnc::input::{Keyboard, Mouse, button as mouse_button, is_text_key};
use myxterm_vnc::policy::{
    self, Button, Card, CardKind, Narrowed, Path, Question, TunnelEnd, TunnelNames,
};
use myxterm_vnc::proto::{
    Auth, CredentialKind, DEFAULT_MAX_PIXELS, Event, FailKind, MAX_PIXELS, MAX_SIDE, Request,
    Secret, Stage, Transport, security,
};
use myxterm_vnc::records::{Records, Word, mac_accounts, pin_scope, via_addr, via_host};
use myxterm_vnc::sequence::{Route, Sequence};
use myxterm_vnc::session::{Pipe, Session};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use crate::remote_view::capture::RELEASE_CHORD;

/// The line with a certificate that was trusted before.
pub(crate) fn trusted(fingerprint: &str) -> String {
    tr!("Trusted: {fingerprint}", fingerprint = fingerprint)
}

/// How long the first press of a PROD confirmation stays armed.
const ARM: Duration = Duration::from_secs(5);
/// The slot in `VncView::stops` of the first-unencrypted card's tick (the buttons use the slots from 0).
const TICK: usize = 7;
/// Longest name and password a Mac's sign-in carries, in bytes.
const MAC_FIELD: usize = 63;
/// The "⋯" menu: its own items, then the sizes.
const OWN_ITEMS: usize = 6;
const MENU_ITEMS: usize = OWN_ITEMS + zoom::SIZES.len();
/// The slot of a card's Details toggle (the last Tab stop when the card has a detail).
const DETAILS: usize = 8;
/// The bell plate shows this long, at most once per this interval (no animation: reduced motion is respected).
const BELL: Duration = Duration::from_millis(1500);
/// The line on a card whose restarted attempt asked a different question (review VNC-VIEW-R1 M2).
fn asks_else() -> &'static str {
    tr!("The server now asks for something else.")
}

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
    /// This address may get the password of a Mac account without protection.
    pub mac: bool,
    /// A certificate is pinned.
    pub pinned: bool,
    /// The record or pin file can't be read (the tab connects to nothing; the editor says so).
    pub unreadable: bool,
}

impl TlsKnown {
    /// Something "Forget TLS record…" would remove.
    pub fn any(&self) -> bool {
        self.tls || self.plain_ok || self.mac || self.pinned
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
        k.mac = mac_agreed(p, via, host, port);
    }
    if let Some(p) = pins {
        match crate::rdp_view::pin_in_scope(p, &scope, host, port) {
            Ok(pin) => k.pinned = pin.is_some(),
            Err(_) => k.unreadable = true,
        }
    }
    k
}

/// Whether this address may get the password of a Mac account without protection. What can't be read says no: the card asks.
fn mac_agreed(records: &std::path::Path, via: Option<&str>, host: &str, port: u16) -> bool {
    Records::open(&mac_accounts(records))
        .is_ok_and(|r| r.lookup(via, host, port) == Ok(Some(Word::MacAccount)))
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
    let scope = pin_scope(via).ok_or(tr!("the SSH tunnel's host can't be part of a record"))?;
    if let Some(p) = records {
        Records::open(p)
            .and_then(|mut r| r.forget(via, host, port))
            .and_then(|_| Records::open(&mac_accounts(p))?.forget(via, host, port))
            .map_err(|e| tr!("the TLS record couldn't be changed: {e}", e = e))?;
    }
    if let Some(p) = pins {
        myxterm_tlstrust::pins::PinStore::open(p)
            .and_then(|mut s| s.remove(&scope, host, port))
            .map_err(|e| tr!("the trusted certificate couldn't be removed: {e}", e = e))?;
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

/// About how wide the environment plate and the armed Control label (in English) are, for [`strip_level`].
const ENV_PLATE_W: f32 = 60.0;
const ARMED_LABEL_W: f32 = 110.0;
/// The size button; the keep-alive plate and "Copy remote text" are measured.
const SIZE_BUTTON_W: f32 = 64.0;

/// The Control button when armed: a second press takes control (a button on a safety surface: reviewed or English).
fn armed_label() -> &'static str {
    myxterm_l10n::tr!(button, "Press again to control")
}

/// [`ARMED_LABEL_W`] for `shown`: scaled by its shaped width over the English one's.
fn armed_label_w(m: &mut impl crate::strip_fit::Measure, shown: &str) -> f32 {
    use crate::strip_fit::Face;
    let english = myxterm_l10n::english(armed_label);
    let (w, en) = (
        m.width(shown, Face::Ui, 11.0),
        m.width(english, Face::Ui, 11.0),
    );
    if en > 0.0 && shown != english {
        ARMED_LABEL_W * (w / en).max(1.0)
    } else {
        ARMED_LABEL_W
    }
}
/// The host never elides below this many characters.
const HOST_MIN_CHARS: f32 = 12.0;

/// What the stage of a connection is called on the connecting card and in the strip.
fn stage_text(s: Stage) -> &'static str {
    match s {
        Stage::Connecting => tr!(ctx = "connect stage", "Connecting…"),
        Stage::Negotiating => tr!("Agreeing on security…"),
        Stage::Tls => tr!("Starting TLS…"),
        Stage::Authenticating => tr!(ctx = "connect stage", "Signing in…"),
        Stage::Initializing => tr!("Opening the desktop…"),
    }
}

/// The helper's exit as a card body (the title already names the engine): "It stopped unexpectedly (<status>)."
fn engine_stopped_text(why: Option<&str>) -> String {
    let status = why
        .map(|w| {
            let w = w
                // l10n: not-ui matches the engine crate's English error text as received
                .strip_prefix("the VNC engine stopped:")
                // l10n: not-ui matches the engine crate's English error text as received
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
        Some(s) => tr!("It stopped unexpectedly ({status}).", status = s),
        None => tr!("It stopped unexpectedly.").into(),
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
    Size,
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
    /// "Remember this password" in the sign-in of the SSH session on the way: the credential is already in the OS store and
    /// belongs to that session.
    AssignCredential {
        session: String,
        made_for: String,
        credential: String,
        label: String,
    },
    /// Close this tab (through the workspace's close, which asks for a live session).
    Close,
}

pub struct VncView {
    /// The saved session as it is now (the editor's changes arrive through [`Self::set_entry`]).
    entry: Entry,
    /// Where the attempt or the connection leads ([`crate::place::of`]), and the SSH session on the way.
    dialled: Option<(String, Option<String>)>,
    /// The environment of the edited session, which leads elsewhere: a PROD tab takes it with its next new attempt.
    next_environment: Option<Option<String>>,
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
    /// The saved sessions of its jump hosts (their key files; only where the built-in engine carries the tunnel).
    via_jumps: Vec<Entry>,
    /// The name stands out in the strip: the desktop just took the keyboard.
    stands_out: Option<Task<()>>,
    /// Who carries this attempt through SSH (checked after the PROD arm) and the names its cards use; `None` on a direct
    /// route. Kept for retries like `via`.
    how: Option<How>,
    /// The system's ssh was tried for this attempt and couldn't sign in.
    ssh_failed: bool,
    names: Option<TunnelNames>,
    /// The SSH session's sign-in in this tab ([`How::Own`]); kept with the tunnel it opened, for a password that is still
    /// being remembered.
    sign_in: Option<(Entity<SshSignIn>, [gpui::Subscription; 2])>,
    /// This attempt's `ssh -W` (review VNC-TUNNEL-R1 M4) or console: one per attempt, never reused.
    tunnel: Option<Way>,
    /// The screen of a virtual machine instead of a VNC server with an address (VIRT-001): no saved session, no
    /// certificate of its own, no record. The way there is encrypted to the server that runs the machine, so the
    /// path is [`Path::TunnelLoopback`].
    screen: Option<Screen>,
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
    /// The tick on a Mac's card, for the question that is shown and no other (review MAC_SIGN_IN_HYPERV_R1, A-M1).
    mac_ok: bool,
    /// [`policy::MAC_ACCOUNT_OFFERED`]; the tests of that way set it.
    mac_account: bool,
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
    /// The card's place in a pane that is lower than the card.
    card_scroll: crate::page_scroll::PageScroll,
    /// A neutral line on the card ([`asks_else`]).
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
    /// The user's last input to the desktop.
    last_input: Option<Instant>,
    clip: clip::Clip,
    keep: keep::Keep,
    zoom: zoom::Zoom,
    captured: bool,
    /// Enter did it and has not come up yet.
    captured_by: Option<crate::held_key::Again>,
    /// PROD opens view-only; turning it off there is a confirmed step. Every tab can turn it on.
    view_only: bool,
    armed: Option<(Armed, Instant)>,
    menu: Option<Menu>,
    /// The menu items' focus handles; the first is focused when a menu opens.
    menu_stops: Vec<FocusHandle>,
    focus_menu: bool,
    /// Where "Send keys", the size and "⋯" were drawn, for their menus.
    keys_anchor: Rc<Cell<Bounds<Pixels>>>,
    size_anchor: Rc<Cell<Bounds<Pixels>>>,
    more_anchor: Rc<Cell<Bounds<Pixels>>>,
    visible: bool,
    shown_once: bool,
    remote: (u16, u16),
    tiles: Vec<Tile>,
    retired: Vec<Arc<RenderImage>>,
    uploaded: tiles::Uploaded,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// The window's device pixels per layout px when the pane was last laid out (0 before that).
    device: Rc<Cell<f32>>,
    /// An input-method composition in progress.
    marked: Option<String>,
    notice: Option<(String, bool)>,
    cut_text_noted: bool,
    bell: Option<Instant>,
    wake: futures::channel::mpsc::UnboundedSender<()>,
    drain: futures::channel::mpsc::UnboundedSender<()>,
    _wake_task: Task<()>,
    _drain_task: Task<()>,
    _subs: Vec<Subscription>,
    #[cfg(test)]
    pub(crate) sent_for_test: Vec<String>,
    #[cfg(test)]
    ssh_for_test: Option<(PathBuf, Limits)>,
    #[cfg(test)]
    portable_for_test: Option<bool>,
    /// Tests: the relays the fake helpers speak through (the test stands in for the helper on the wire).
    #[cfg(test)]
    pub(crate) relays_for_test: Rc<std::cell::RefCell<Vec<myxterm_remote_display::relay::Relay>>>,
}

impl EventEmitter<VncEvent> for VncView {}

fn edit_card(m: &str) -> Card {
    ended_card(
        tr!(ctx = "card title", "Can't connect"),
        tr!("{m}. Edit the session.", m = m),
        &[Button::EditSession, Button::Close],
    )
}

fn cant_start_tunnel(e: &std::io::Error) -> Card {
    ended_card(
        tr!("SSH tunnel failed"),
        tr!("Couldn't start the tunnel: {e}", e = e),
        &[Button::Reconnect, Button::Close],
    )
}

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

/// Whether an open tab's session is the one to open. Addresses that aren't saved have no id: two of them are two hosts,
/// and showing one in place of the other would lead to the wrong computer (BUG-285).
pub fn same_session(open: Option<&String>, id: &str) -> bool {
    !id.is_empty() && open.is_some_and(|o| o == id)
}

impl VncView {
    /// `via`: the saved session `entry` tunnels through (the workspace looks it up), if any.
    pub fn new(
        entry: &Entry,
        via: Option<&Entry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        let mut v = Self::with(entry, Dial::Engine, records_path(), pins_path(), window, cx);
        v.via_entry = via.cloned();
        v.prod = v.prod || v.via_prod();
        v.view_only = v.prod;
        v
    }

    /// The screen of a virtual machine; `entry` is made up and has only its name, server and environment.
    pub(crate) fn screen(
        entry: &Entry,
        screen: Screen,
        #[cfg(test)] fake: Option<FakeDial>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> VncView {
        #[cfg(not(test))]
        let dial = Dial::Engine;
        #[cfg(test)]
        let dial = fake.map_or(Dial::Engine, Dial::Fake);
        let mut v = Self::with(entry, dial, None, None, window, cx);
        v.screen = Some(screen);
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
        let user = cx.new(|cx| {
            TextInput::new(
                tr!(ctx = "sign-in card", "User name"),
                entry.user.as_deref().unwrap_or_default(),
                cx,
            )
        });
        let password = cx.new(|cx| SecureInput::new(tr!(ctx = "sign-in card", "Password"), cx));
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
            // Behind the lock no key is for the computer; a Ctrl+C that copied a selected text, or a key for its menu.
            if crate::workspace::app_lock::locked() || window.default_prevented() {
                return;
            }
            let took = weak
                .update(cx, |v, cx| v.intercept(&ev.keystroke, window, cx))
                .unwrap_or(false);
            if took {
                cx.stop_propagation();
            }
        });
        let blur = cx.on_blur(&focus, window, |this, _, cx| this.release_keyboard(cx));
        // Told before anything is drawn: a covered window may draw nothing, and what is held would stay down there.
        let active = cx.observe_window_activation(window, |this, window, cx| {
            if this.captured && !window.is_window_active() {
                this.release_keyboard(cx);
            }
        });
        // The 8-byte note follows what is typed.
        let typed = cx.observe(&password, |_, _, cx| cx.notify());
        VncView {
            entry: entry.clone(),
            dialled: None,
            next_environment: None,
            host,
            port,
            via: None,
            path: policy::Path::Direct,
            via_entry: None,
            via_jumps: Vec::new(),
            stands_out: None,
            how: None,
            ssh_failed: false,
            sign_in: None,
            names: None,
            tunnel: None,
            screen: None,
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
            mac_ok: false,
            mac_account: policy::MAC_ACCOUNT_OFFERED,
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
            card_scroll: crate::page_scroll::PageScroll::new(),
            card_note: None,
            focus_card: true,
            stops: (0..9).map(|_| cx.focus_handle()).collect(),
            stop_count: Cell::new(0),
            details_open: false,
            keyboard: Keyboard::new(),
            mouse: Mouse::new(),
            last_input: None,
            clip: clip::Clip::default(),
            keep: keep::Keep::default(),
            zoom: zoom::Zoom::default(),
            captured: false,
            captured_by: None,
            view_only: prod,
            armed: None,
            menu: None,
            menu_stops: (0..MENU_ITEMS).map(|_| cx.focus_handle()).collect(),
            focus_menu: false,
            keys_anchor: Rc::new(Cell::new(Bounds::default())),
            size_anchor: Rc::new(Cell::new(Bounds::default())),
            more_anchor: Rc::new(Cell::new(Bounds::default())),
            visible: false,
            shown_once: false,
            remote: (0, 0),
            tiles: Vec::new(),
            retired: Vec::new(),
            uploaded: tiles::Uploaded::default(),
            bounds: Rc::new(Cell::new(Bounds::default())),
            device: Rc::new(Cell::new(0.0)),
            marked: None,
            notice: None,
            cut_text_noted: false,
            bell: None,
            wake: tx,
            drain: drain_tx,
            _wake_task: wake_task,
            _drain_task: drain_task,
            _subs: vec![intercept, blur, active, typed],
            #[cfg(test)]
            sent_for_test: Vec::new(),
            #[cfg(test)]
            ssh_for_test: None,
            #[cfg(test)]
            portable_for_test: None,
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
            // PROD by a jump host only: the session's own environment doesn't say it.
            return (self.via_entry.as_ref())
                .and_then(|v| v.environment.clone())
                .filter(|e| myxterm_sessions::is_prod_env(e))
                .or_else(|| Some("prod".into()));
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
            .is_some_and(|v| crate::ssh_tab::way_is_prod(v, &self.via_jumps))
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

    /// Whether the start card is up, and whether the tab takes no keys.
    #[cfg(test)]
    pub(crate) fn waits_for_test(&self) -> (bool, bool) {
        (matches!(self.phase, Phase::Start), self.view_only)
    }

    fn address(&self) -> String {
        if let Some(s) = &self.screen {
            return s.what.clone();
        }
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// What the close confirmation names.
    pub fn close_label(&self) -> String {
        if let Some(s) = &self.screen {
            return format!("{} (VNC, {})", s.what, s.server); // l10n: not-ui names
        }
        match &self.via {
            Some(v) => format!("{} through {v} (VNC)", self.address()),
            None => format!("{} (VNC)", self.address()),
        }
    }

    /// For the list of last connections (SESS-112).
    pub(crate) fn link_now(&self) -> crate::workspace::last_view::LinkNow {
        use crate::workspace::last_view::LinkNow;
        match self.phase {
            Phase::Connected => LinkNow::Up,
            Phase::Ended { .. } => LinkNow::Broken,
            _ => LinkNow::Quiet,
        }
    }

    /// Whether a helper runs for this tab (every state that holds one: closing asks first).
    pub fn is_live(&self) -> bool {
        self.session.is_some() && !matches!(self.phase, Phase::Start | Phase::Ended { .. })
    }

    fn way_of(e: &Entry, via: Option<&Entry>) -> (String, Option<String>) {
        (crate::place::of(e), via.map(crate::place::of))
    }

    /// Whether session `e`, which goes through `via`, leads to where this tab is. While nothing is connected it does:
    /// the next attempt is the session's.
    pub(crate) fn leads_there(&self, e: &Entry, via: Option<&Entry>) -> bool {
        match self.phase {
            Phase::Start | Phase::Ended { .. } => e.kind == myxterm_sessions::Kind::Vnc,
            _ => (self.dialled.as_ref()).is_none_or(|d| *d == Self::way_of(e, via)),
        }
    }

    /// The saved session was edited (review VNC-VIEW-R1 minor 8). The next attempt (Reconnect) uses its host, port
    /// and Require TLS; a live connection keeps the identity it dialled. The environment applies at once, but that of a
    /// session that leads elsewhere takes no PROD off ([`keeps_prod`]), not even after the end: a retry goes to the old
    /// place.
    pub fn set_entry(&mut self, entry: &Entry, via: Option<&Entry>, cx: &mut Context<Self>) {
        let keeps = keeps_prod(self.prod, || {
            matches!(self.phase, Phase::Start)
                || (self.dialled.as_ref()).is_none_or(|d| *d == Self::way_of(entry, via))
        });
        // PROD may have come from the SSH session on the way.
        let own = if keeps {
            self.environment()
        } else {
            self.entry.environment.clone()
        };
        self.entry = Entry {
            environment: own,
            ..entry.clone()
        };
        self.via_entry = via.cloned();
        self.next_environment = keeps.then(|| entry.environment.clone());
        if !keeps {
            self.set_environment(entry.environment.clone(), cx);
        }
        cx.notify();
    }

    /// A new attempt goes where the session leads: its environment counts again.
    fn take_environment(&mut self, cx: &mut Context<Self>) {
        if let Some(env) = self.next_environment.take() {
            self.set_environment(env, cx);
        }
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
                            body: tr!(
                                safety,
                                "This session is now marked PROD, and PROD never connects without encryption. This connection has no TLS, so MyXterm ended it. {way_out}",
                                way_out = policy::PROD_WAY_OUT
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

    /// The next connection draws nothing of this one's picture ([`tiles::forget`]).
    fn forget_picture(&mut self) {
        tiles::forget(&mut self.tiles, &mut self.retired, &mut self.uploaded);
    }

    /// Ends the attempt with `card`. The typed password is wiped and no answer is carried any further.
    fn end(&mut self, mut card: Card, detail: Option<String>, cx: &mut Context<Self>) {
        if self.screen.is_some() {
            // There is no saved session to edit and no address for another program.
            (card.buttons).retain(|b| !matches!(b, Button::EditSession | Button::SystemClient));
        }
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.clip = clip::Clip::default();
        self.keep = keep::Keep::default();
        self.forget_picture();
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
        self.phase = Phase::Ended { card, detail };
        self.focus_card = true;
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
        self.take_environment(cx);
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
            tr!(
                safety,
                "The SSH tunnel's host can't be part of a trusted-certificate record, so nothing was sent. Edit the SSH session."
            )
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
                tr!(
                    safety,
                    "MyXterm can't read which VNC hosts used TLS before ({file}): {e}. Without it MyXterm can't tell whether {address} may connect without TLS, so nothing was sent. Repair the file, or remove it to start over: MyXterm then forgets which hosts used TLS, so every VNC host may connect without TLS again until it uses TLS once more.",
                    file = p.display(),
                    e = e,
                    address = self.address()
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
                        tr!("VNC engine error"),
                        tr!("Couldn't start the VNC engine: {e}", e = e),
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
                        tr!("VNC engine error"),
                        tr!("Couldn't start the VNC engine: {e}", e = e),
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

    /// The saved sessions of the tunnel session's jump hosts.
    pub(crate) fn set_jumps(&mut self, jumps: Vec<Entry>) {
        self.via_jumps = jumps;
        // A jump host may be what makes a new tab PROD; an open one follows in `set_entry`.
        if matches!(self.phase, Phase::Start) && !self.prod && self.via_prod() {
            self.prod = true;
            self.view_only = true;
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

    /// Tests: shown to the user and past "Connect to …?".
    #[cfg(test)]
    pub(crate) fn shown_and_dialled(&self) -> bool {
        self.visible && !matches!(self.phase, Phase::Start)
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

    /// Spawns the system's ssh, then the helper speaking through it, then the relay between them (review VNC-TUNNEL-R1
    /// M4).
    fn open_tunnel(
        &self,
        carrier: &myxterm_tunnels::SshVia,
        request: &Request,
    ) -> Result<(Box<dyn Pipe>, RelayTunnel), Card> {
        // A missing engine opens no SSH connection.
        if self.engine_missing() {
            return Err(engine_missing_card());
        }
        let program = self.ssh_program();
        let child = ssh_inside::start_system(program.as_deref(), carrier, &self.host, self.port)
            .map_err(|e| match e {
                NotStarted::Missing => policy::tunnel_card(
                    TunnelEnd::SshMissing,
                    &self.names.clone().unwrap_or_default(),
                ),
                NotStarted::Session(m) => edit_card(&m),
                NotStarted::Failed(e) => ended_card(
                    tr!("SSH tunnel failed"),
                    tr!("Couldn't start ssh: {e}", e = e),
                    &[Button::Reconnect, Button::Close],
                ),
            })?;
        self.carry(child, request)
    }

    fn engine_missing(&self) -> bool {
        matches!(self.dial, Dial::Engine) && myxterm_vnc::engine_path().is_none()
    }

    /// The helper, speaking through `child`.
    fn carry(
        &self,
        child: StdioChild,
        request: &Request,
    ) -> Result<(Box<dyn Pipe>, RelayTunnel), Card> {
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
        .map_err(|e| cant_start_tunnel(&e))?;
        Ok((pipe, tunnel))
    }

    /// The SSH session's own sign-in, in this tab (PROTO-113). The helper starts when the way is open.
    fn sign_in(&mut self, request: Request, sequence: Sequence, cx: &mut Context<Self>) {
        if self.engine_missing() {
            return self.end(engine_missing_card(), None, cx);
        }
        let Some(via) = self.via_now().cloned() else {
            return self.end_tunnel(TunnelEnd::ViaMissing, &[], cx);
        };
        let tab = self.focus.clone();
        let around = Around {
            prod: self.prod,
            ssh: self.ssh_program(),
            ssh_failed: self.ssh_failed,
        };
        match SshSignIn::start(
            &via,
            &self.via_jumps,
            &self.host,
            self.port,
            tab,
            around,
            cx,
        ) {
            Ok(s) => {
                let subs = [
                    cx.subscribe(&s, Self::on_sign_in),
                    cx.observe(&s, |_, _, cx| cx.notify()),
                ];
                self.sign_in = Some((s, subs));
                self.pending = Some((request, sequence));
                self.phase = Phase::Connecting(Stage::Connecting);
            }
            Err(m) => self.end(edit_card(&m), None, cx),
        }
    }

    fn on_sign_in(&mut self, s: Entity<SshSignIn>, ev: &SignInEvent, cx: &mut Context<Self>) {
        match ev {
            SignInEvent::Opened => {
                let child = s.update(cx, |s, _| s.take());
                if let (Some(child), Some((request, sequence))) = (child, self.pending.take()) {
                    let carried = self.carry(child, &request);
                    self.launched(
                        carried.map(|(p, t)| (p, Way::Ssh(t))),
                        request,
                        sequence,
                        cx,
                    );
                }
            }
            SignInEvent::Failed(why, text) => {
                let end = ssh_inside::tunnel_end(*why, None);
                self.end_tunnel(end, std::slice::from_ref(text), cx);
            }
            SignInEvent::Elsewhere(text) => self.end(edit_card(text), None, cx),
            SignInEvent::Cancelled => self.disconnect(cx),
            SignInEvent::Remembered {
                session,
                made_for,
                credential,
                label,
            } => cx.emit(VncEvent::AssignCredential {
                session: session.clone(),
                made_for: made_for.clone(),
                credential: credential.clone(),
                label: label.clone(),
            }),
        }
        cx.notify();
    }

    /// The SSH session's question is what the tab shows.
    fn asks_ssh(&self, cx: &App) -> bool {
        self.pending.is_some() && (self.sign_in.as_ref()).is_some_and(|(s, _)| s.read(cx).asks(cx))
    }

    /// The system's ssh couldn't sign in or doesn't know the server's key, and nobody chose it: MyXterm's own sign-in goes
    /// on, which can ask.
    fn goes_on(&mut self, end: TunnelEnd, cx: &mut Context<Self>) -> bool {
        if !self.how.as_ref().is_some_and(|h| h.goes_on(end)) {
            return false;
        }
        let Some(request) = self.request.clone() else {
            return false;
        };
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.close_tunnel();
        self.how = Some(How::Own);
        self.ssh_failed = true;
        let sequence = Sequence::new(request.clone(), self.route());
        self.launch(request, sequence, cx);
        true
    }

    fn route(&self) -> Route {
        Route {
            prod: self.prod,
            path: self.path,
        }
    }

    /// Starts the helper and, on a thread of its own, the console it speaks through.
    fn open_screen(&self, s: &Screen, request: &Request) -> Result<(Box<dyn Pipe>, Way), Card> {
        let (pipe, relay) = self.spawn_relayed(request)?;
        let wake = self.wake.clone();
        let link = ConsoleLink::start(
            s.open.clone(),
            relay,
            Box::new(move || {
                let _ = wake.unbounded_send(());
            }),
        )
        .map_err(|e| screen_card(e.to_string()))?;
        Ok((pipe, Way::Console(link)))
    }

    /// The bytes go through the app: through `ssh` or a console.
    fn relayed(&self) -> bool {
        self.how.is_some() || self.screen.is_some()
    }

    /// Starts a relayed attempt now.
    fn launch(&mut self, request: Request, sequence: Sequence, cx: &mut Context<Self>) {
        let opened = match (&self.screen, &self.how) {
            (Some(s), _) => self.open_screen(s, &request),
            (None, Some(How::System { carrier, .. })) => {
                (self.open_tunnel(carrier, &request)).map(|(pipe, t)| (pipe, Way::Ssh(t)))
            }
            (None, _) => {
                self.sign_in(request, sequence, cx);
                cx.notify();
                return;
            }
        };
        self.launched(opened, request, sequence, cx);
    }

    fn launched(
        &mut self,
        opened: Result<(Box<dyn Pipe>, Way), Card>,
        request: Request,
        sequence: Sequence,
        cx: &mut Context<Self>,
    ) {
        match opened {
            Ok((pipe, tunnel)) => {
                self.forget_picture();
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
                    tr!("SSH tunnel failed"),
                    tr!("Couldn't wait for the previous SSH tunnel to end."),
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
        self.sign_in = None;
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
        if let Some(Way::Console(l)) = &self.tunnel {
            let why = match l.end() {
                None | Some(End::Closed) => return false,
                Some(End::NotOpened(why)) => why,
                Some(End::Silent) => tr!("The machine's screen said nothing. Try Reconnect; if it stays so, look at its console in Proxmox itself.").into(),
            };
            self.end(screen_card(why), None, cx);
            return true;
        }
        let Some(Way::Ssh(t)) = &self.tunnel else {
            return false;
        };
        let Some((end, lines)) = ssh_inside::ended(t) else {
            return false;
        };
        if let Some(t) = self.tunnel.take() {
            self.closing.extend(t.stop());
        }
        if !self.goes_on(end, cx) {
            self.end_tunnel(end, &lines, cx);
        }
        true
    }

    /// Ends the attempt with a tunnel card; ssh's last lines go under Details only, escaped and capped (review
    /// VNC-TUNNEL-R1 M10).
    fn end_tunnel(&mut self, end: TunnelEnd, lines: &[String], cx: &mut Context<Self>) {
        let names = self.names.clone().unwrap_or_default();
        let mut card = policy::tunnel_card(end, &names);
        // MyXterm's own sign-in asks: what the card says about the system's ssh isn't so.
        if self.how == Some(How::Own) && matches!(end, TunnelEnd::AuthFailed | TunnelEnd::Other(_))
        {
            card.body = sign_in::end_text(end, &names, true);
        }
        let detail = (!lines.is_empty()).then(|| policy::ssh_details(lines));
        self.end(card, detail, cx);
        self.detail_from_ssh = true;
    }

    /// Until the first server byte the card says the tunnel is opening (review VNC-TUNNEL-R1 M4).
    fn tunnel_opening(&self) -> bool {
        self.relayed()
            && (self.pending.is_some() || self.tunnel.as_ref().is_some_and(|t| !t.first_byte()))
    }

    /// The card when a retry's request has nothing left once the record and pin read now are applied (another tab
    /// may have recorded TLS or trusted a certificate since the card came; review VNC-VIEW-R1 M3).
    fn nothing_left_card(&self) -> Card {
        Card {
            kind: CardKind::Policy,
            title: tr!(safety, "Not connected: TLS required").into(),
            body: tr!(
                safety,
                "Since this card came, {address} was marked as using TLS (it connected with TLS, a certificate was trusted for it, or Require TLS was turned on), and this attempt had no TLS. MyXterm stopped before sending a password or any input.",
                address = self.address()
            ),
            buttons: vec![Button::Reconnect, Button::Close],
        }
    }

    /// Starts an attempt. The order (VNC-UI-R4 M1): the pin, the record, the PROD arm, the engine; an unreadable
    /// pin or record file stops before anything else.
    fn start(&mut self, how: Attempt, window: &mut Window, cx: &mut Context<Self>) {
        // A new attempt takes the edited session's identity; a retry keeps the one it retries.
        if matches!(how, Attempt::New { .. }) {
            self.take_environment(cx);
            self.dialled = Some(Self::way_of(&self.entry, self.via_now()));
            self.host = self.entry.host.trim().to_string();
            self.port = self.entry.port.unwrap_or(VNC_PORT);
            // The via identity (review VNC-TUNNEL-R1 B2): the tunnel session's `host:port`, read now and kept by
            // retries. Whether that session may carry the tunnel is checked after the PROD arm (M4).
            self.via = None;
            self.how = None;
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
            self.path = match self.screen {
                Some(_) => policy::Path::TunnelLoopback,
                None => policy::path_for(self.via.as_deref().map(via_host), &self.host),
            };
            let target = self.address();
            if let Some(n) = &mut self.names {
                n.target = target;
            }
        }
        if let Err(m) = crate::remote_desktop::target(&self.entry) {
            self.end(edit_card(&m), None, cx);
            cx.notify();
            return;
        }
        let pin = match self.read_pin() {
            Ok(pin) => pin,
            Err(m) => {
                self.end(
                    ended_card(
                        tr!(ctx = "card title", "Not connected"),
                        m,
                        &[Button::Close],
                    ),
                    None,
                    cx,
                );
                cx.notify();
                return;
            }
        };
        let record = match self.read_record() {
            Ok(w) => w,
            Err(m) => {
                self.end(
                    ended_card(
                        tr!(ctx = "card title", "Not connected"),
                        m,
                        &[Button::Close],
                    ),
                    None,
                    cx,
                );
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
            self.ssh_failed = false;
            match ssh_inside::how(self.via_now(), self.portable()) {
                Ok(how) if how.goes_on(TunnelEnd::SshMissing) && self.ssh_program().is_none() => {
                    self.how = Some(How::Own)
                }
                Ok(how) => self.how = Some(how),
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
            self.mac_account,
        );
        // A console has a password of its own and nothing else: a server that offers less is not the one that was asked.
        let allowed = match self.screen {
            Some(_) => allowed & myxterm_vnc::proto::allowed::VNC_AUTH,
            None => allowed,
        };
        // Review VNC-TUNNEL-GATE B6: a retry keeps the route it retries; a session whose route was edited since (a
        // tunnel added or removed) starts nothing until Reconnect reads the new one.
        if !matches!(how, Attempt::New { .. })
            && self.entry.desktop.tunnel_via.is_some() != self.how.is_some()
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
            None if self.relayed() => Request {
                transport: Transport::Relay,
                host: String::new(),
                port: 0,
                // A console speaks no TLS of its own, so its engine isn't told a name either.
                tls_name: match self.screen {
                    Some(_) => "console".into(), // l10n: not-ui a name nobody checks
                    None => self.host.clone(),
                },
                allowed,
                max_width: MAX_SIDE,
                max_height: MAX_SIDE,
                max_pixels: if std::mem::take(&mut self.larger_once) {
                    MAX_PIXELS
                } else {
                    DEFAULT_MAX_PIXELS
                },
                pin,
                fast: self.entry.desktop.fast_picture,
                clipboard: self.clip_wanted(),
                account_first: !self.user.read(cx).text().trim().is_empty(),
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
                fast: self.entry.desktop.fast_picture,
                clipboard: self.clip_wanted(),
                account_first: !self.user.read(cx).text().trim().is_empty(),
            },
        };
        // ssh starts exactly when the helper is told to speak through it: a direct request under a tunnel (or the
        // reverse) is never spawned.
        if (request.transport == Transport::Relay) != self.relayed() {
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
            self.mac_ok = false;
            self.answer_go = None;
            self.answer_password = None;
            self.password.update(cx, |p, cx| p.clear(cx));
        }
        self.answered_go = None;
        self.no_record = no_record;
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.close_tunnel();
        self.detail_from_ssh = false;
        self.record = record;
        self.narrowed = narrowed;
        let sequence = Sequence::new(request.clone(), self.route());
        if self.relayed() {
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
                self.forget_picture();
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
            can_retry_without_tls: self.retry.is_some(),
            minor: seq.map_or(self.facts.minor, |s| s.minor()),
            has_detail,
            tunnel: self.tunnel_context(),
            mac: seq.and_then(|s| s.auth()) == Some(Auth::MacAccount),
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
        self.card_note = Some(asks_else());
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
                    tr!("VNC engine stopped"),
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
                self.tunnel_ending();
                self.retry = self
                    .session
                    .as_ref()
                    .and_then(|s| s.sequence().retry_trusting());
                self.phase = Phase::Trust(info);
                self.focus_card = true;
            }
            Event::CertChanged { pinned, presented } => {
                self.tunnel_ending();
                self.phase = Phase::Changed { pinned, presented };
                self.focus_card = true;
            }
            Event::NeedPassword { kind, .. } => {
                if self.screen.is_some() {
                    return self.screen_password(kind, cx);
                }
                let q = self.question();
                self.asking = q;
                self.phase = Phase::Password(kind);
                match self.answer_password.take() {
                    Some(a) if Some(a) == q => {
                        self.submit_password(cx);
                        return;
                    }
                    Some(_) => self.asks_else(cx),
                    None => {}
                }
                self.focus_card = true;
            }
            Event::Connected {
                width, height, tls, ..
            } => {
                self.connected(width, height, tls);
                self.start_keep_alive(cx);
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
                    self.notice = Some((
                        tr!("The remote copied text; this session doesn't share its clipboard.").into(),
                        false,
                    ));
                }
            }
            Event::ClipboardReady { asks } => self.clip_ready(asks, cx),
            Event::NeedText => self.answer_need_text(cx),
            Event::RemoteText(t) => self.remote_text(&t, cx),
            Event::RemoteTextTooLong => self.remote_text_too_long(),
            Event::TextNotSent => self.text_not_sent(),
            // Input waits for the picture: `refreshing()` and `input_on()` read the sequence.
            Event::Refreshed { .. } => {}
            Event::Closed { .. } => self.end(
                ended_card(
                    tr!(ctx = "card title", "Disconnected"),
                    tr!("The server closed the connection (the computer was shut down, the user logged out, or the VNC server stopped)."),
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
        let mac = s.sequence().chosen() == Some(security::APPLE_DH);
        let asks = match mac {
            true => policy::mac_account_asks(
                self.prod,
                (self.records_file.as_deref())
                    .is_some_and(|p| mac_agreed(p, self.via.as_deref(), &self.host, self.port)),
            ),
            false => policy::ask_before_unencrypted(self.path, unencrypted, self.record),
        };
        if asks {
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
            // A tick belongs to the question it was set under; this card is a new one.
            self.plain_ok = false;
            self.mac_ok = false;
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
                        title: tr!(ctx = "card title", "Not connected").into(),
                        body: tr!(
                            safety,
                            "MyXterm's checks refused to go on with this connection. MyXterm stopped before sending a password or any input."
                        )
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
        self.clip = clip::Clip::default();
        self.last_input = None;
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
        // The tick on a Mac's card is about its password and this address; it says nothing about other sign-ins.
        let mac = self.for_mac();
        if std::mem::take(&mut self.mac_ok)
            && mac
            && !self.prod
            && let Some(p) = &self.records_file
        {
            // Not written: the card asks again next time.
            let _ = Records::open(&mac_accounts(p)).and_then(|mut r| {
                r.record(self.via.as_deref(), &self.host, self.port, Word::MacAccount)
            });
        }
        if let Some(word) = policy::record_to_write(
            self.prod,
            self.path,
            self.record,
            verified,
            self.plain_ok && !mac,
            self.no_record,
        ) && let Some(p) = &self.records_file
        {
            let saved = Records::open(p)
                .and_then(|mut r| r.record(self.via.as_deref(), &self.host, self.port, word));
            if let Err(e) = saved {
                self.notice = Some((
                    if word == Word::Tls {
                        tr!(
                            "Connected, but MyXterm couldn't note that {address} uses TLS: {e}",
                            address = self.address(),
                            e = e
                        )
                    } else {
                        tr!(
                            "Connected, but MyXterm couldn't note that {address} uses no TLS: {e}",
                            address = self.address(),
                            e = e
                        )
                    },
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
        // The one place that decides it: `None` unless this failure may be retried without TLS (review of #445, M1).
        self.retry = self
            .session
            .as_ref()
            .and_then(|s| s.sequence().retry_without_tls());
        let detail = (!detail.is_empty()).then(|| detail.to_string());
        let card = policy::card_for(kind, numbers, &self.context(detail.is_some()));
        self.end(card, detail, cx);
    }

    fn submit_unencrypted(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.phase, Phase::Unencrypted) {
            return;
        }
        if self.for_mac() && !self.mac_ok {
            self.card_error = Some(tr!("Tick the line first, or cancel.").into());
            cx.notify();
            return;
        }
        self.card_error = None;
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

    /// The shown card or sign-in is about the account of a Mac (security type 30).
    fn for_mac(&self) -> bool {
        self.facts.chosen == Some(security::APPLE_DH)
    }

    fn submit_password(&mut self, cx: &mut Context<Self>) {
        let Phase::Password(kind) = self.phase else {
            return;
        };
        if let Some(why) = self.password.read(cx).input_problem() {
            self.card_error = Some(crate::secure_input::problem_text(why).into());
            cx.notify();
            return;
        }
        // Apple's fields hold 63 bytes each. Refused here, never cut. (A zero byte can't be in these fields: they take no
        // control characters, and the engine refuses it too.)
        if self.for_mac()
            && (self.password.read(cx).byte_count() > MAC_FIELD
                || self.user.read(cx).text().trim().len() > MAC_FIELD)
        {
            let most = MAC_FIELD;
            self.card_error = Some(tr!(
                "The Mac's sign-in takes at most {most} bytes for the name and for the password. Nothing was sent.",
                most = most
            ));
            cx.notify();
            return;
        }
        // An empty password is an answer too (some servers take one).
        if self.stopped_waiting.is_some() || self.session.is_none() {
            // The field keeps the password for the new attempt's same question.
            self.restart_after_wait(cx);
            return;
        }
        let user = if kind == CredentialKind::UserPassword {
            let u = self.user.read(cx).text();
            if u.trim().is_empty() {
                self.card_error = Some(tr!("Type the user name.").into());
                cx.notify();
                return;
            }
            match Secret::new(zeroize::Zeroizing::new(u.trim().to_string())) {
                Some(s) => Some(s),
                None => {
                    self.card_error = Some(tr!("The user name is too long.").into());
                    cx.notify();
                    return;
                }
            }
        } else {
            None
        };
        let secret = self.password.update(cx, |p, cx| p.take_zeroizing(cx));
        let Some(secret) = Secret::new(secret) else {
            self.card_error = Some(tr!("The password is too long.").into());
            cx.notify();
            return;
        };
        let Some(s) = &mut self.session else { return };
        match s.credentials(user, secret) {
            Ok(()) => {
                self.card_error = None;
                self.card_note = None;
                self.phase = Phase::Connecting(Stage::Authenticating);
                self.focus_card = true;
                let _ = self.drain.unbounded_send(());
            }
            Err(v) => self.end(
                ended_card(
                    tr!("VNC engine error"),
                    tr!("The password could not be sent ({why}).", why = v.0),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
                cx,
            ),
        }
        cx.notify();
    }

    /// The console's own password answers for the user: it came with the console and is good for nothing else.
    fn screen_password(&mut self, kind: CredentialKind, cx: &mut Context<Self>) {
        let secret = match &self.tunnel {
            Some(Way::Console(l)) if kind == CredentialKind::Password => l.password(),
            _ => None,
        };
        let sent = (secret.and_then(Secret::new))
            .zip(self.session.as_mut())
            .is_some_and(|(p, s)| s.credentials(None, p).is_ok());
        if !sent {
            let why = tr!("The console asks for another sign-in than the server announced.");
            return self.end(screen_card(why.into()), None, cx);
        }
        self.phase = Phase::Connecting(Stage::Authenticating);
        let _ = self.drain.unbounded_send(());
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
                        tr!(ctx = "card title", "Not connected"),
                        tr!("This attempt can't be retried with the certificate. Reconnect to see it again."),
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
            .ok_or_else(|| tr!(ctx = "data folder", "no data folder").to_string())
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
                        tr!(safety, "Certificate trusted"),
                        tr!(
                            safety,
                            "The certificate is trusted for this host and port. Reconnect to use it."
                        ),
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
                    cx,
                ),
            },
            Ok(false) => self.end(
                ended_card(
                    tr!(ctx = "card title", "Not connected"),
                    tr!(
                        safety,
                        "A certificate is already trusted for {address}. MyXterm doesn't replace it from here.",
                        address = self.address()
                    ),
                    &[Button::Close],
                ),
                None,
                cx,
            ),
            Err(e) => self.end(
                ended_card(
                    tr!(ctx = "card title", "Not connected"),
                    tr!(
                        safety,
                        "Couldn't save the trusted certificate: {e}",
                        e = e
                    ),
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
                tr!(ctx = "card title", "Disconnected"),
                tr!("You ended the session."),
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
            Button::ConnectWithoutTls if self.prod => self.reconnect(false, window, cx),
            // Without a request there is nothing to start: this button never starts an attempt with TLS.
            Button::ConnectWithoutTls => {
                if let Some(r) = self.retry.take() {
                    self.start(Attempt::WithoutTls(r), window, cx);
                }
            }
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
        self.last_input = Some(Instant::now());
        let Some(s) = &mut self.session else { return };
        if !s.input(cmds) {
            let reset = self.keyboard.release_all();
            s.input(&reset);
            if s.take_refused() > 0 {
                self.notice = Some((
                    tr!("Input faster than the connection accepts: some keys were not sent.")
                        .into(),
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

    /// The Enter that gave this desktop the keyboard is still down: its repeats are not typed there.
    fn capture_key_repeats(&mut self, k: &Keystroke) -> bool {
        let repeats = k.key == "enter"
            && (self.captured_by.as_mut()).is_some_and(|a| !a.pressed(Instant::now()));
        if !repeats {
            self.captured_by = None;
        }
        repeats
    }

    fn intercept(&mut self, k: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.captured || !self.input_on() || !self.focus.is_focused(window) {
            return false;
        }
        if self.marked.is_some() {
            return false;
        }
        if k.is_modifier_key() {
            // GPUI's own keystroke for a modifier pressed and released alone: as a key it kept the release from this pane
            // (BUG-329).
            let out = self.keyboard.modifiers_changed(mods(&k.modifiers));
            self.send(&out);
            return true;
        }
        if self.capture_key_repeats(k) {
            return true;
        }
        self.keyboard.note_down(&k.key);
        if is_release_chord(k) {
            self.release_keyboard(cx);
            return true;
        }
        if os_reserved(k) {
            let out = self.keyboard.kept_here();
            self.send(&out);
            return false;
        }
        // Text goes through the OS text-input system (see `replace_text_in_range`).
        if is_text_key(&k.key, k.key_char.as_deref(), mods(&k.modifiers)) {
            return false;
        }
        if clip::is_paste(k) && !self.before_paste(cx) {
            return true; // several lines for PROD wait for the second press
        }
        let out = self
            .keyboard
            .key_down(&k.key, k.key_char.as_deref(), mods(&k.modifiers));
        self.send(&out);
        true
    }

    fn capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.input_on() && !self.captured {
            self.captured = true;
            self.keyboard.begin_capture();
            self.offer_clipboard(false, cx);
            // As in an RDP tab: the name stands out for a moment.
            self.stands_out = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(chrome::STANDS_OUT).await;
                let _ = this.update(cx, |v, cx| {
                    v.stands_out = None;
                    cx.notify();
                });
            }));
            cx.notify();
        }
    }

    /// MyXterm was locked: what is held down goes up on the desktop now, not with the next key that reaches the tab.
    pub(crate) fn let_go_for_lock(&mut self, cx: &mut Context<Self>) {
        self.release_keyboard(cx);
    }

    #[cfg(test)]
    pub(crate) fn has_keyboard_for_test(
        &mut self,
        take: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if take {
            // There is no server behind it that could allow input.
            self.phase = Phase::Connected;
            window.focus(&self.focus, cx);
            self.captured = true;
        }
        self.captured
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
        Some(self.placed().to_remote(pos))
    }

    fn mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        // Another button than the left one gives a card no keyboard ([`chrome::left_only`]).
        let card = !matches!(self.phase, Phase::Connected) && window.default_prevented();
        if !card
            && (matches!(self.phase, Phase::Connected) || !self.focus.contains_focused(window, cx))
        {
            window.focus(&self.focus, cx);
        }
        self.pan(ev.position, cx);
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

    fn mouse_move(&mut self, ev: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Only the picture here moves: also for who just looks.
        self.pan(ev.position, cx);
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
                self.captured_by = Some(crate::held_key::Again::new(Instant::now()));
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
        self.paste_keys_released();
        self.captured_by = None;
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
        self.paste_keys_released();
        if self.captured && self.input_on() {
            let out = self.keyboard.modifiers_changed(mods(&ev.modifiers));
            self.send(&out);
        }
    }

    /// "Type the clipboard" may send keys here now (never to a view-only tab).
    pub(crate) fn can_type(&self) -> bool {
        self.input_on()
    }

    /// One character as key presses, whoever has the keyboard. False: not sent.
    pub(crate) fn type_char(&mut self, ch: char) -> bool {
        let ok = self.can_type();
        if ok {
            let out = self.keyboard.typed(ch);
            self.send(&out);
        }
        ok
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
        self.for_mac() || !self.no_record && !self.prod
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
                out.push(self.password.read(cx).focus_handle(cx));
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

    fn upload(&mut self) {
        let Some(s) = &self.session else { return };
        let tiles = &mut self.tiles;
        let retired = &mut self.retired;
        let uploaded = &mut self.uploaded;
        let exact = (self.zoom)
            .place(self.bounds.get(), self.remote, self.device.get())
            .exact;
        s.with_framebuffer(|fb| tiles::upload(fb, tiles, retired, uploaded, exact));
    }

    #[cfg(test)]
    pub(crate) fn connected_for_test(&mut self) {
        self.dialled = Some(Self::way_of(&self.entry, self.via_now()));
        self.phase = Phase::Connected;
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

/// How the helper's bytes reach the VNC server when it has no socket of its own.
enum Way {
    Ssh(RelayTunnel),
    Console(ConsoleLink),
}

impl Way {
    fn first_byte(&self) -> bool {
        match self {
            Way::Ssh(t) => t.first_byte(),
            Way::Console(l) => l.first_byte(),
        }
    }

    fn mark_ending(&self) {
        match self {
            Way::Ssh(t) => t.mark_ending(),
            Way::Console(l) => l.mark_ending(),
        }
    }

    /// The clean end. What it returns is waited for before the next `ssh`; consoles don't need that.
    fn close(self, limits: Limits) -> Option<std::thread::JoinHandle<()>> {
        match self {
            Way::Ssh(t) => t.close(limits),
            Way::Console(l) => {
                l.close();
                None
            }
        }
    }

    fn stop(self) -> Option<std::thread::JoinHandle<()>> {
        match self {
            Way::Ssh(t) => t.stop(),
            Way::Console(_) => None,
        }
    }
}

/// There is no console. `why` says so in words.
fn screen_card(why: String) -> Card {
    ended_card(
        tr!(ctx = "card title", "Can't connect"),
        why,
        &[Button::Reconnect, Button::Close],
    )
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

/// A card button's label and look. Disconnect on a downgrade stop is the only, and so the primary, way on.
/// A retry after the session's route was edited (review VNC-TUNNEL-GATE B6).
fn route_changed_card() -> Card {
    ended_card(
        tr!("The session was changed"),
        tr!(
            safety,
            "Its route changed while this card was open, so nothing was sent. Reconnect to use the new route."
        ),
        &[Button::Reconnect, Button::Close],
    )
}

/// The VNC engine is not next to the app.
fn engine_missing_card() -> Card {
    ended_card(
        tr!("VNC engine missing"),
        tr!(
            "MyXterm's VNC engine ({engine}) isn't installed next to the app.",
            engine = myxterm_vnc::ENGINE_NAME
        ),
        &[Button::SystemClient, Button::Close],
    )
}

/// Characters of the via name on the strip plate: the name is cut, never the words around it (review VNC-TUNNEL-R1
/// §5).
const VIA_PLATE_CHARS: usize = 24;

pub(crate) fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n {
        s.chars().take(n - 1).collect::<String>() + "\u{2026}"
    } else {
        s.to_string()
    }
}

/// `beside_no_tls`: the card also offers "Connect without TLS…", a safety text: then every button of it is one, so
/// the card never mixes languages.
fn button_face(b: Button, beside_no_tls: bool) -> (&'static str, ButtonKind) {
    match b {
        Button::Close if beside_no_tls => (
            tr!(button, ctx = "card button", "Close"),
            ButtonKind::Secondary,
        ),
        Button::Reconnect if beside_no_tls => (
            tr!(button, ctx = "card button", "Reconnect"),
            ButtonKind::Secondary,
        ),
        Button::EditSession if beside_no_tls => (
            tr!(button, ctx = "card button", "Edit session…"),
            ButtonKind::Secondary,
        ),
        Button::SystemClient if beside_no_tls => (
            tr!(button, ctx = "card button", "Open in system VNC app"),
            ButtonKind::Ghost,
        ),
        Button::Disconnect => (
            tr!(ctx = "remote desktop", "Disconnect"),
            ButtonKind::Secondary,
        ),
        Button::Close => (tr!(ctx = "remote desktop", "Close"), ButtonKind::Secondary),
        Button::Reconnect => (
            tr!(ctx = "remote desktop", "Reconnect"),
            ButtonKind::Secondary,
        ),
        Button::ReconnectLarger => (
            tr!("Reconnect once with the larger limit"),
            ButtonKind::Secondary,
        ),
        Button::EditSession => (tr!("Edit session…"), ButtonKind::Secondary),
        Button::SystemClient => (tr!("Open in system VNC app"), ButtonKind::Ghost),
        Button::OpenSshSession => (tr!("Open SSH session"), ButtonKind::Secondary),
        Button::ConnectWithoutTls => (tr!(safety, "Connect without TLS…"), ButtonKind::Ghost),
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
    crate::workspace::focusable_flat(div().id(id))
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
            toggle(this, cx);
            cx.notify();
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
                .text_color(c(color::TEXT))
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
            .debug_selector(move || format!("vnc-card-button-{i}"))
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
                    crate::workspace::focusable_flat(div().id("vnc-details"))
                        .px(px(4.0))
                        .mx(px(-4.0))
                        .track_focus(&self.stops[DETAILS])
                        .role(Role::Button)
                        .aria_label(if open {
                            tr!(ctx = "details toggle", "Hide details")
                        } else {
                            tr!(ctx = "details toggle", "Details")
                        })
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
                            tr!(ctx = "details toggle", "▾ Details")
                        } else {
                            tr!(ctx = "details toggle", "▸ Details")
                        }),
                )
                .when(open, |b| {
                    b.child(chrome::note(
                        if self.detail_from_ssh {
                            format!("{}:", policy::SSH_DETAILS_LABEL)
                        } else {
                            tr!("Text from the server:").to_string()
                        },
                        color::TEXT_TERTIARY,
                    ))
                    .child(
                        chrome::note(d.to_string(), color::TEXT_TERTIARY)
                            .font_family(theme::MONO_FONT),
                    )
                });
        }
        let shown = card_buttons(self.prod, card);
        let no_tls = shown.contains(&Button::ConnectWithoutTls);
        let buttons = shown
            .into_iter()
            .enumerate()
            .map(|(i, b)| {
                let (label, kind) = button_face(b, no_tls);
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
                tr!(
                    safety,
                    "Connect to PROD {address}?",
                    address = self.address()
                ),
                tr!(
                    safety,
                    "PROD: MyXterm connects only with TLS, and the desktop opens view-only."
                ),
            )
        } else {
            (tr!("Connect to {address}?", address = self.address()), "")
        };
        let label = if armed {
            tr!(safety, "Press again to connect")
        } else {
            tr!(button, ctx = "card button", "Connect")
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
                tr!(button, ctx = "card button", "Close"),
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
                    tr!(
                        safety,
                        "Press Connect again within 5 seconds to connect to this PROD host."
                    ),
                    color::WARN,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, title, body)
    }

    fn connecting_card(&self, s: Stage, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = vec![self.card_button(
            0,
            tr!(ctx = "connecting card", "Cancel"),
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
                    None if self.screen.is_some() && self.tunnel_opening() => tr!(
                        "Asking {server} for the console\u{2026}",
                        server = self.screen.as_ref().map_or("", |s| s.server.as_str())
                    ),
                    Some(n) if self.tunnel_opening() => {
                        tr!("Opening the SSH tunnel through “{via}”…", via = n.via)
                    }
                    _ => tr!(
                        ctx = "address then stage",
                        "{address} {stage}",
                        address = self.address(),
                        stage = stage_text(s)
                    ),
                },
                color::TEXT_SECONDARY,
            ))
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr!(ctx = "card title", "Connecting").into(),
            body,
        )
    }

    fn waiting_line(&self) -> Option<gpui::Div> {
        self.stopped_waiting.map(|_| {
            chrome::note(
                tr!(
                    "The server stopped waiting for your answer. Answering starts a new connection."
                ),
                color::TEXT_TERTIARY,
            )
        })
    }

    fn note_line(&self) -> Option<gpui::Div> {
        self.card_note.map(|n| chrome::note(n, color::WARN))
    }

    /// Before a Mac gets the password of an account without protection: what that means, and a tick for this address.
    fn mac_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let buttons = vec![
            self.card_button(
                0,
                tr!(button, ctx = "card button", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                tr!(button, ctx = "card button", "Continue"),
                ButtonKind::Ghost,
                |this, _, cx| this.submit_unencrypted(cx),
                cx,
            ),
        ];
        let tick_focus = self.stops[TICK].clone();
        let address = self.address();
        let own = self.path == Path::TunnelLoopback;
        let danger = match self.path {
            Path::Direct => tr!(
                safety,
                "Nothing proves that your Mac is what answers at {address}. Whoever answers gets the name and the password of the Mac account, and whoever listens on the way reads the screen and everything you type.",
                address = address
            ),
            Path::TunnelLoopback => tr!(
                safety,
                "SSH proves the computer, not the program: whatever listens on {address} of the SSH server gets the name and the password of the Mac account. If other people have accounts there, one of them may listen instead of the Mac's Screen Sharing.",
                address = address
            ),
            Path::TunnelSameHost | Path::TunnelOnward => tr!(
                safety,
                "SSH protects only the way to the SSH server. From there on nothing proves that your Mac is what answers at {address}: whoever answers gets the name and the password of the Mac account, and whoever listens there reads the screen and everything you type.",
                address = address
            ),
        };
        let tick = match own {
            true => tr!(
                safety,
                "Send the Mac password to what listens on {address} there",
                address = address
            ),
            false => tr!(
                safety,
                "Send the Mac password to {address} without protection",
                address = address
            ),
        };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(danger, if own { color::WARN } else { color::ERROR }))
            .when(!own, |d| {
                d.child(chrome::note(
                    tr!(
                        "The safe way: turn on Remote Login on the Mac, save an SSH session to it, and let this session go through that one with the host 127.0.0.1."
                    ),
                    color::TEXT_SECONDARY,
                ))
            })
            .child(checkbox(
                "vnc-mac-ok",
                &tick_focus,
                self.mac_ok,
                tick,
                |this, _| this.mac_ok = !this.mac_ok,
                cx,
            ))
            .child(chrome::note(
                match self.prod {
                    true => tr!("On PROD this is asked each time."),
                    false if self.via.is_some() => tr!(
                        "MyXterm keeps this for the SSH session and this address, not for the computer: if the SSH session leads to another one, you aren't asked again."
                    ),
                    false => tr!(
                        "MyXterm keeps this for the address, not for the computer: if another one gets the address, you aren't asked again."
                    ),
                },
                color::TEXT_TERTIARY,
            ))
            .when_some(self.card_error.clone(), |d, e| {
                d.child(chrome::note(e, color::ERROR))
            })
            .children(self.note_line())
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr!(safety, "This Mac asks for one of its accounts").into(),
            body,
        )
    }

    fn unencrypted_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        if self.for_mac() {
            return self.mac_card(cx);
        }
        let f = self.facts;
        let choice = match f.chosen {
            Some(security::NONE) => tr!(ctx = "unencrypted choice", "no password"),
            Some(security::VNC_AUTH) => tr!(ctx = "unencrypted choice", "VNC password"),
            _ => tr!(ctx = "unencrypted choice", "no TLS"),
        };
        let buttons = vec![
            self.card_button(
                0,
                tr!(button, ctx = "card button", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                tr!(safety, "Connect unencrypted"),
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
                tr!(
                    safety,
                    "{address} offers no TLS. The screen and everything you type, passwords typed into the remote desktop included, cross the network readable.",
                    address = self.address()
                ),
                color::ERROR,
            ))
            .when(f.chosen == Some(security::VNC_AUTH), |d| {
                d.child(chrome::note(
                    tr!(
                        safety,
                        "The VNC password itself is not sent, only a weak (DES) proof of it that can be attacked offline."
                    ),
                    color::TEXT_SECONDARY,
                ))
            })
            .child(chrome::note(
                tr!(
                    "RFB 3.{minor} · {choice} · nothing was sent yet.",
                    minor = f.minor,
                    choice = choice
                ),
                color::TEXT_TERTIARY,
            ))
            .when(self.tick_shown(), |d| {
                d.child(checkbox(
                    "vnc-plain-ok",
                    &tick_focus,
                    self.plain_ok,
                    tr!(
                        safety,
                        "Don't show this again for {address}",
                        address = self.address()
                    ),
                    |this, _| this.plain_ok = !this.plain_ok,
                    cx,
                ))
            })
            .children(self.note_line())
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr!(safety, "This connection is not encrypted").into(),
            body,
        )
    }

    /// The password card's line on how the answer travels (VNC-UI-R4 wording).
    fn transport_line(&self) -> Option<gpui::Div> {
        let (text, col) = match self.facts.auth? {
            // Review VNC-TUNNEL-R1 §5: the card states the transport.
            Auth::VncAuth if matches!(self.path, Path::TunnelLoopback | Path::TunnelSameHost) => (
                tr!("Only a weak (DES) proof of the password is sent through the SSH tunnel.")
                    .to_string(),
                color::TEXT_SECONDARY,
            ),
            Auth::VncAuth if self.path == Path::TunnelOnward => (
                tr!(
                    safety,
                    "Only a weak (DES) proof of the password is sent through the SSH tunnel to “{via}”, then unencrypted to {address}; the session after it is readable on that network.",
                    via = self.names.as_ref().map_or("", |n| n.via.as_str()),
                    address = self.address()
                ),
                color::ERROR,
            ),
            Auth::VncAuth => (
                tr!(
                    safety,
                    "Not encrypted. Only a weak (DES) proof of the password is sent; the session after it is readable on the network."
                )
                .to_string(),
                color::ERROR,
            ),
            Auth::X509Vnc => (
                tr!(
                    "Inside TLS (certificate {fingerprint}…, {how}).",
                    fingerprint = self
                        .verified
                        .map(|v| short_fingerprint(&v))
                        .unwrap_or_default(),
                    how = if self.facts.pinned && self.narrowed.pinned {
                        tr!(ctx = "certificate state", "pinned")
                    } else if self.facts.pinned {
                        // "Trust once": this attempt only accepts it; nothing was saved.
                        tr!(ctx = "certificate state", "trusted for this connection")
                    } else {
                        tr!(ctx = "certificate state", "trusted by this computer")
                    }
                ),
                color::TEXT_SECONDARY,
            ),
            Auth::X509Plain => (
                tr!("User name and password go to the server inside TLS. The server receives the password itself.")
                    .to_string(),
                color::TEXT_SECONDARY,
            ),
            Auth::MacAccount if self.path == Path::TunnelLoopback => (
                tr!(
                    safety,
                    "The name and password of an account of the Mac. What listens on {address} of the SSH server receives the password itself, through the SSH tunnel. MyXterm doesn't store it.",
                    address = self.address()
                ),
                color::WARN,
            ),
            Auth::MacAccount => (
                tr!(
                    safety,
                    "The name and password of an account of this Mac. Whoever answers at {address} receives the password itself; nobody checks that it is your Mac. MyXterm doesn't store it.",
                    address = self.address()
                ),
                color::ERROR,
            ),
            Auth::None | Auth::X509None => return None,
        };
        Some(chrome::note(text, col))
    }

    fn password_card(&self, kind: CredentialKind, cx: &mut Context<Self>) -> gpui::Div {
        // VNC passwords (also inside TLS, X509Vnc) count 8 bytes: said once the field holds more.
        let long = matches!(self.facts.auth, Some(Auth::VncAuth | Auth::X509Vnc))
            && self.password.read(cx).byte_count() > 8;
        let buttons = vec![
            self.card_button(
                0,
                tr!(button, ctx = "sign-in card", "Sign in"),
                ButtonKind::Primary,
                |this, _, cx| this.submit_password(cx),
                cx,
            ),
            self.card_button(
                1,
                tr!(button, ctx = "card button", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
        ];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(kind == CredentialKind::UserPassword, |d| {
                d.child(self.user.clone())
            })
            .child(self.password.clone())
            .when(long, |d| {
                d.child(chrome::note(
                    tr!("VNC passwords use only the first 8 bytes; the rest is ignored."),
                    color::TEXT_TERTIARY,
                ))
            })
            .children(self.transport_line())
            .children(self.note_line())
            .when_some(self.card_error.clone(), |d, e| {
                d.child(chrome::note(e, color::ERROR))
            })
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr!("Sign in to {address}", address = self.address()),
            body,
        )
    }

    fn trust_card(&self, info: &CertInfo, cx: &mut Context<Self>) -> gpui::Div {
        // Cancel first and focused (review VNC-VIEW-R1 B1): Enter never trusts.
        let buttons = vec![
            self.card_button(
                0,
                tr!(button, ctx = "card button", "Cancel"),
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                tr!(button, ctx = "certificate card", "Trust once"),
                ButtonKind::Secondary,
                |this, window, cx| this.trust(false, window, cx),
                cx,
            ),
            self.card_button(
                2,
                tr!(safety, "Always trust for this host and port"),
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
                tr!(
                    safety,
                    "This computer doesn't trust the certificate {address} presented. Nothing was sent.",
                    address = self.address()
                ),
                color::TEXT_SECONDARY,
            ))
            .child(crate::rdp_view::RdpView::cert_lines(info))
            .child(chrome::note(
                if plain_password {
                    tr!(
                        safety,
                        "If you trust it, MyXterm connects again and only accepts this certificate: once, or from now on for this host and port. The server receives the password itself. Compare the fingerprint with the one its administrator sees."
                    )
                } else {
                    tr!(
                        safety,
                        "If you trust it, MyXterm connects again and only accepts this certificate: once, or from now on for this host and port. Compare the fingerprint with the one its administrator sees."
                    )
                },
                color::WARN,
            ))
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr!(safety, ctx = "card title", "Untrusted certificate").into(),
            body,
        )
    }

    fn changed_card(
        &self,
        pinned: &[u8; 32],
        presented: &CertInfo,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let buttons = vec![self.card_button(
            0,
            tr!(button, ctx = "card button", "Disconnect"),
            ButtonKind::Secondary,
            |this, _, cx| this.disconnect(cx),
            cx,
        )];
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(chrome::note(
                tr!(
                    safety,
                    "{address} presented a different certificate from the one you trusted. Someone may be intercepting the connection. Nothing was sent.",
                    address = self.address()
                ),
                color::ERROR,
            ))
            .child(
                chrome::note("", color::TEXT_TERTIARY).child(crate::rdp_view::fingerprint_text(
                    &trusted(&myxterm_tlstrust::fingerprint_hex(pinned)),
                ))
                .font_family(theme::MONO_FONT),
            )
            .child(crate::rdp_view::RdpView::cert_lines(presented))
            // As the downgrade stop: the way to clear a pin is the session's, never offered for PROD.
            .when(!self.prod, |d| {
                d.child(chrome::note(
                    tr!(
                        safety,
                        "If the server's certificate was really replaced: Edit session > Forget TLS record…"
                    ),
                    color::TEXT_SECONDARY,
                ))
            })
            .child(self.buttons_row(buttons));
        chrome::card_frame(
            self.prod,
            tr!(safety, ctx = "card title", "Certificate changed").into(),
            body,
        )
    }

    /// The security plate (VNC-UI-R4 M8): what the connection has once connected, else the policy in neutral text
    /// (review VNC-VIEW-R1 M6: before the first attempt too).
    fn security_plate(&self) -> (String, u32, bool) {
        let plain = self
            .session
            .as_ref()
            .is_some_and(|s| s.sequence().unencrypted());
        let connected = matches!(self.phase, Phase::Connected);
        if let Some(s) = &self.screen {
            let to = cut(&s.server, VIA_PLATE_CHARS);
            return match connected {
                true => (
                    tr!(ctx = "security plate", "TLS to {server}", server = to),
                    color::OK,
                    false,
                ),
                false => (to, color::TEXT_TERTIARY, false),
            };
        }
        // Review VNC-TUNNEL-R1 §5: on a tunnel the plate says which part is encrypted, from the app's own state.
        if self.path != Path::Direct {
            let via = self
                .names
                .as_ref()
                .map_or(String::new(), |n| cut(&n.via, VIA_PLATE_CHARS));
            return match (connected, plain, self.path) {
                (false, _, _) if matches!(self.phase, Phase::Start | Phase::Ended { .. }) => (
                    tr!(ctx = "security plate", "SSH tunnel").into(),
                    color::TEXT_TERTIARY,
                    false,
                ),
                (false, _, _) => (
                    tr!("SSH tunnel (connecting)").into(),
                    color::TEXT_TERTIARY,
                    false,
                ),
                (true, true, Path::TunnelOnward) => (
                    tr!(safety, "SSH to {via}, then UNENCRYPTED", via = via),
                    color::ERROR,
                    true,
                ),
                (true, false, Path::TunnelOnward) => (
                    format!("SSH to {via} \u{00b7} TLS \u{00b7} X.509"),
                    color::OK,
                    false,
                ),
                (true, true, _) => (
                    tr!(ctx = "security plate", "SSH tunnel").into(),
                    color::TEXT_SECONDARY,
                    false,
                ),
                (true, false, _) => (
                    "SSH tunnel \u{00b7} TLS \u{00b7} X.509".into(),
                    color::OK,
                    false,
                ),
            };
        }
        let (text, col, warn) = match (&self.phase, plain) {
            (Phase::Connected, true) => (tr!(safety, "Not encrypted"), color::ERROR, true),
            (Phase::Connected, false) if self.narrowed.pinned => {
                (tr!("TLS · trusted certificate"), color::OK, false)
            }
            (Phase::Connected, false) => ("TLS", color::OK, false),
            _ if self.prod || self.entry.desktop.require_tls || self.narrowed.any() => {
                (tr!("TLS required"), color::TEXT_TERTIARY, false)
            }
            _ => (tr!("TLS if offered"), color::TEXT_TERTIARY, false),
        };
        (text.into(), col, warn)
    }

    /// How the connected session signs in, in neutral text (warning colour only for no password without TLS).
    fn auth_plate(&self) -> Option<(&'static str, u32)> {
        // A console's password is nobody's: it came with it.
        if !matches!(self.phase, Phase::Connected) || self.screen.is_some() {
            return None;
        }
        Some(match self.session.as_ref()?.sequence().auth()? {
            // Neutral where the SSH tunnel ends on the VNC server's machine (review VNC-TUNNEL-R1 §5).
            Auth::None if matches!(self.path, Path::TunnelLoopback | Path::TunnelSameHost) => {
                (tr!(ctx = "auth plate", "No password"), color::TEXT_TERTIARY)
            }
            Auth::None => (tr!(ctx = "auth plate", "No password"), color::WARN),
            Auth::X509None => (tr!(ctx = "auth plate", "No password"), color::TEXT_TERTIARY),
            Auth::VncAuth | Auth::X509Vnc => (
                tr!(ctx = "auth plate", "VNC password"),
                color::TEXT_TERTIARY,
            ),
            Auth::X509Plain => (tr!("User + password"), color::TEXT_TERTIARY),
            Auth::MacAccount => (tr!(ctx = "auth plate", "Mac account"), color::TEXT_TERTIARY),
        })
    }

    /// What the strip's optional parts take besides the rest, for [`strip_level`]. The armed label ("Press again
    /// to control", a safety affordance) grows with its translation: its English width times how much wider the
    /// shown text is than the English, both shaped (APP-111 review M6.5). English is exactly as before.
    fn strip_extra(&self, m: &mut impl crate::strip_fit::Measure) -> f32 {
        let env = crate::terminal_view::strip_spec_remote(self.environment().as_deref())
            .0
            .map_or(0.0, |_| ENV_PLATE_W);
        let armed = if self.is_armed(Armed::Control) {
            armed_label_w(m, self.view_only_label())
        } else {
            0.0
        };
        let connected = matches!(self.phase, Phase::Connected);
        let size = if connected { SIZE_BUTTON_W } else { 0.0 };
        // Padding, border and gap of a plate or button.
        let mut part = |text: &str| m.width(text, crate::strip_fit::Face::Ui, 11.0) + 26.0;
        let keep = (self.keep_alive_now()).map_or(0.0, |m| part(&keep_alive_text(m)));
        let held = match self.holds_text() {
            true => part(tr!("Copy remote text")),
            false => 0.0,
        };
        let send = match self.can_send_text() {
            true => part(send_label()),
            false => 0.0,
        };
        WHO_PAD + env + armed + size + keep + held + send
    }

    fn view_only_label(&self) -> &'static str {
        if !self.view_only {
            myxterm_l10n::tr!(button, ctx = "VNC", "View only")
        } else if self.is_armed(Armed::Control) {
            armed_label()
        } else {
            myxterm_l10n::tr!(button, ctx = "VNC", "Control")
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
                Phase::Connecting(_) if self.screen.is_some() => None,
                Phase::Connecting(_) if self.asks_ssh(cx) => {
                    Some(tr!("Waiting for your SSH sign-in").to_string())
                }
                Phase::Connecting(_) if self.tunnel_opening() => {
                    Some(tr!("Opening the SSH tunnel…").to_string())
                }
                Phase::Connecting(s) => Some(stage_text(*s).to_string()),
                _ => None,
            }
        } else if self.refreshing() {
            Some(tr!("Refreshing…").into())
        } else if self.captured {
            Some(match level {
                StripLevel::Full => tr!(
                    "keyboard captured · {chord} releases",
                    chord = RELEASE_CHORD
                ),
                _ => tr!(
                    ctx = "short strip hint",
                    "{chord} releases",
                    chord = RELEASE_CHORD
                ),
            })
        } else {
            Some(match level {
                StripLevel::Full => tr!("click or press Enter to control").into(),
                _ => tr!("click to control").into(),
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
                chrome::who(
                    self.stands_out.is_some(),
                    self.environment().as_deref(),
                    focused,
                )
                .flex_shrink(1.0)
                .min_w(px(HOST_MIN_CHARS * mono_char + mono_char + WHO_PAD))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_middle()
                    .child(self.address()),
            )
            .when(level == StripLevel::Full, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(match self.screen {
                            Some(_) => tr!(ctx = "a virtual machine", "Console"),
                            None => "VNC \u{00b7} built-in",
                        }),
                )
            })
            .child(crate::workspace::plate(sec_text, sec_col, sec_warn))
            .when_some(
                self.auth_plate().filter(|_| level != StripLevel::Overflow),
                |d, (text, col)| d.child(crate::workspace::plate(text.into(), col, false)),
            )
            .when(view_only_plate, |d| {
                d.child(crate::workspace::plate(
                    tr!("VIEW ONLY · input off").into(),
                    color::TEXT_TERTIARY,
                    false,
                ))
            })
            .when_some(
                self.keep_alive_now().filter(|_| level != StripLevel::Overflow),
                |d, m| {
                    d.child(
                        crate::workspace::plate(
                            keep_alive_text(m),
                            if self.prod { color::WARN } else { color::TEXT_TERTIARY },
                            false,
                        )
                        .id("vnc-keep-alive")
                        .debug_selector(|| "vnc-keep-alive".into())
                        .tooltip(crate::files_panel::tip(
                            tr!(
                                "Every {m} min without input, the remote pointer moves one pixel and back, so the remote session doesn't lock or log off. No keys are sent. Edit the session to turn it off.",
                                m = m
                            ),
                            &[],
                        )),
                    )
                },
            )
            .when(bell, |d| {
                d.child(crate::workspace::plate(
                    tr!(ctx = "strip plate", "Bell").into(),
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
        if connected {
            if level == StripLevel::Overflow {
                row = row.child(anchored(
                    self.more_anchor.clone(),
                    strip_button("vnc-more", "\u{22ef}")
                        .flex_none()
                        .debug_selector(|| "vnc-more".into())
                        .aria_label(tr!(ctx = "menu", "More"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_menu(Menu::More, cx);
                        })),
                ));
            } else {
                // View only for every tab, at every width (VNC-UI-R4 M8); turning it off on PROD takes two presses.
                row = row
                    .when(self.holds_text(), |d| {
                        d.child(
                            strip_button("vnc-copy-remote", tr!("Copy remote text"))
                                .flex_none()
                                .debug_selector(|| "vnc-copy-remote".into())
                                .tooltip(crate::files_panel::tip(
                                    tr!("The remote copied text while you weren't working in this pane, so it wasn't put on your clipboard. Click to copy it."),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.copy_held(cx))),
                        )
                    })
                    .when(self.can_send_text(), |d| {
                        d.child(
                            strip_button("vnc-send-text", send_label())
                                .flex_none()
                                .debug_selector(|| "vnc-send-text".into())
                                .tooltip(crate::files_panel::tip(
                                    tr!("This server can't ask for your text. Pasting in the desktop sends it too; for its own Paste menu, send it first."),
                                    &[],
                                ))
                                .on_click(cx.listener(|this, _, _, cx| this.send_text(cx))),
                        )
                    })
                    .child(
                        strip_button("vnc-view-only", self.view_only_label())
                            .flex_none()
                            .debug_selector(|| "vnc-view-only".into())
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_view_only(cx))),
                    )
                    .child(anchored(
                        self.keys_anchor.clone(),
                        strip_button("vnc-keys", tr!("Send keys ▾"))
                            .flex_none()
                            .debug_selector(|| "vnc-keys".into())
                            .when(!keys_on, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.input_on() {
                                    this.open_menu(Menu::Keys, cx);
                                }
                            })),
                    ))
                    .child(anchored(
                        self.size_anchor.clone(),
                        strip_button("vnc-size", format!("{} \u{25be}", self.zoom_label()))
                            .flex_none()
                            .debug_selector(|| "vnc-size".into())
                            .aria_label(tr!(ctx = "remote desktop", "Size"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_menu(Menu::Size, cx);
                            })),
                    ))
                    .child(
                        strip_button("vnc-refresh", tr!(ctx = "strip button", "Refresh"))
                            .flex_none()
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        strip_button("vnc-disconnect", tr!(ctx = "remote desktop", "Disconnect"))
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
            crate::workspace::focusable_flat(div().id(id))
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
            tr!(
                safety,
                "Send Ctrl+Alt+Del to {address}? It can reboot a Linux console.",
                address = self.address()
            )
        } else {
            // l10n: not-ui key chord
            "Ctrl+Alt+Del".to_string()
        };
        // Under the button that opened it: Send keys from its left edge, "⋯" to its right edge.
        let root = self.bounds.get();
        let anchor = match which {
            Menu::Keys => self.keys_anchor.get(),
            Menu::Size => self.size_anchor.get(),
            Menu::More => self.more_anchor.get(),
        };
        let mut d = div()
            .id("vnc-menu")
            .absolute()
            .top(px(size::IDENTITY_STRIP))
            .role(Role::Menu)
            .aria_label(match which {
                Menu::Keys => tr!("Send keys"),
                Menu::Size => tr!(ctx = "remote desktop", "Size"),
                Menu::More => tr!(ctx = "menu", "More"),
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
                Menu::Keys | Menu::Size => d.left(anchor.origin.x - root.origin.x),
                Menu::More => d.right(
                    (root.origin.x + root.size.width) - (anchor.origin.x + anchor.size.width),
                ),
            }
        } else {
            d.right(px(8.0))
        };
        let sizes = |d: gpui::Stateful<gpui::Div>, first: usize, cx: &mut Context<Self>| {
            let mut d = d;
            for (i, (id, percent)) in zoom::SIZES.into_iter().enumerate() {
                let on = self.zoomed() == percent;
                let row = item(first + i, id, zoom::label(percent))
                    .role(Role::MenuItemRadio)
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .when(on, |d| d.text_color(c(color::ACCENT)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_zoom(percent, cx);
                        this.after_menu_item(window, cx);
                    }));
                d = d.child(row);
            }
            d
        };
        if which == Menu::Size {
            return sizes(d, 0, cx);
        }
        d = d.child(
            item(0, "vnc-menu-cad", cad)
                .when(!self.input_on(), |d| d.opacity(0.5))
                .when(!self.prod, |d| {
                    d.tooltip(crate::files_panel::tip(
                        tr!("It can reboot a Linux console."),
                        &[],
                    ))
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.ctrl_alt_del(cx);
                    this.after_menu_item(window, cx);
                })),
        );
        if which == Menu::More {
            d = d
                .child(
                    item(1, "vnc-menu-view-only", self.view_only_label().into()).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.toggle_view_only(cx);
                            this.after_menu_item(window, cx);
                        }),
                    ),
                )
                .child(
                    item(
                        2,
                        "vnc-menu-refresh",
                        tr!(ctx = "strip button", "Refresh").into(),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.refresh(cx);
                        this.after_menu_item(window, cx);
                    })),
                )
                .child(
                    item(
                        3,
                        "vnc-menu-disconnect",
                        tr!(ctx = "remote desktop", "Disconnect").into(),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                )
                .when(self.holds_text(), |d| {
                    d.child(
                        item(4, "vnc-menu-copy", tr!("Copy remote text").into()).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.copy_held(cx);
                                this.after_menu_item(window, cx);
                            }),
                        ),
                    )
                })
                .when(self.can_send_text(), |d| {
                    d.child(
                        item(5, "vnc-menu-send", send_label().into()).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.send_text(cx);
                                this.after_menu_item(window, cx);
                            },
                        )),
                    )
                })
                .child(
                    div()
                        .px_3()
                        .pt_1()
                        .text_size(px(size::UI_SECONDARY))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!(ctx = "remote desktop", "Size")),
                );
            d = sizes(d, OWN_ITEMS, cx);
        }
        d
    }
}

/// Left and right of the name in the strip ([`chrome::who`]).
const WHO_PAD: f32 = 8.0;

fn send_label() -> &'static str {
    tr!(button, ctx = "VNC", "Send clipboard")
}

fn keep_alive_text(mins: u16) -> String {
    tr!("keep-alive · {m} min", m = mins)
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
        let device_cell = self.device.clone();
        let uploaded = self.uploaded;
        let zoom = self.zoom;
        // The strip's level from the last frame's width; a new width that changes it draws once more (review
        // VNC-VIEW-R1 M6).
        let extra = self.strip_extra(&mut crate::strip_fit::Shaper { window });
        let level = strip_level(f32::from(self.bounds.get().size.width), extra);
        let me = cx.entity_id();
        let input_entity = cx.entity();
        let input_focus = self.focus.clone();
        let surface = canvas(
            move |bounds, window, cx| {
                bounds_cell.set(bounds);
                let device = window.scale_factor();
                device_cell.set(device);
                if connected && uploaded.other_than(zoom.place(bounds, remote, device)) {
                    // Not now: while a frame is being drawn GPUI drops it.
                    cx.defer(move |cx| cx.notify(me));
                }
                if strip_level(f32::from(bounds.size.width), extra) != level {
                    cx.defer(move |cx| cx.notify(me));
                }
            },
            move |bounds, _, window, cx| {
                myxterm_ui_scale::handle_input(
                    window,
                    &input_focus,
                    ElementInputHandler::new(bounds, input_entity),
                    cx,
                );
                let (w, h) = remote;
                let at = zoom.place(bounds, remote, window.scale_factor());
                if w != 0 && h != 0 {
                    tiles::paint_at(at, Rect { x: 0, y: 0, w, h }, tiles, window);
                }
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
            Phase::Connecting(_) if self.asks_ssh(cx) => {
                (self.sign_in.as_ref()).map(|(s, _)| div().max_w_full().child(s.clone()))
            }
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
                    .aria_label(tr!(
                        "Remote desktop, {address}, {security}",
                        address = self.address(),
                        security = sec_text
                    ))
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
                        d.child(chrome::over_pane(&self.card_scroll, card))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bug_285_unsaved_addresses_are_told_apart() {
        let open = |id: &str| Some(id.to_string());
        assert!(!same_session(open("").as_ref(), ""));
        assert!(same_session(open("a").as_ref(), "a"));
        assert!(!same_session(open("b").as_ref(), "a") && !same_session(None, "a"));
    }
    use gpui::{TestAppContext, VisualTestContext};
    use myxterm_remote_display::supervisor::{Frame, TrySend};
    use myxterm_vnc::proto::{Command, FailPhase, Offered, allowed, connected_frame, failed_frame};
    use std::cell::RefCell;

    /// What a session without a reason to narrow allows: everything but a Mac's account (`policy::MAC_ACCOUNT_OFFERED`).
    const WITHOUT_TLS_TOO: u32 = allowed::ALL & !allowed::MAC_ACCOUNT;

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
        // APP-111 review M6.5: English as before; a longer translation of the armed label folds the strip sooner.
        let m = &mut crate::strip_fit::tests::Fixed;
        assert_eq!(armed_label_w(m, armed_label()), ARMED_LABEL_W);
        myxterm_l10n::with_lang(myxterm_l10n::Lang::Pseudo, || {
            let shown = myxterm_l10n::modal(armed_label).text;
            assert!(armed_label_w(m, shown) > ARMED_LABEL_W * 1.2, "{shown}");
        });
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
        let (vnc, cx) = view(cx, lab, entry(prod));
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

    /// BUG-241: the Enter that gives the desktop the keyboard, held a moment longer, isn't typed there.
    #[gpui::test]
    fn the_held_enter_that_captures_types_nothing(cx: &mut TestAppContext) {
        let lab = Lab::new("held-enter");
        let (vnc, cx) = connected(cx, &lab, false);
        for marked in [true, false] {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.release_keyboard(cx)));
            sent(&vnc, cx);
            crate::held_key::hold("enter", marked, cx);
            assert!(cx.update(|_, cx| vnc.read(cx).captured));
            let s = sent(&vnc, cx);
            assert!(
                !s.iter().any(|c| c.contains("down: true")),
                "{marked} {s:?}"
            );
            cx.simulate_keystrokes("enter");
            assert!(!sent(&vnc, cx).is_empty(), "a new press");
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse("enter").expect("key"),
            });
        }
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

    fn clip(cx: &mut VisualTestContext) -> Option<String> {
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|i| i.text()))
    }

    fn copy(text: &str, cx: &mut VisualTestContext) {
        cx.update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.into())));
    }

    fn remote(text: &str) -> Event {
        Event::RemoteText(myxterm_vnc::proto::ClipText::new(text.into()).unwrap())
    }

    /// The clipboard commands the helper got since the last look: "?" announced, "-" nothing, else the text.
    fn crossed(h: &Helper) -> Vec<String> {
        let sent = std::mem::take(&mut *h.sent.borrow_mut());
        (sent.into_iter())
            .filter_map(|c| match c {
                Command::ClipboardAvailable => Some("?".into()),
                Command::ClipboardText(None) => Some("-".into()),
                Command::ClipboardText(Some(t)) => Some(t.expose().into()),
                _ => None,
            })
            .collect()
    }

    fn notice(vnc: &Entity<VncView>, cx: &mut VisualTestContext) -> String {
        cx.update(|_, cx| vnc.read(cx).notice.clone())
            .map_or(String::new(), |n| n.0)
    }

    fn key_up(key: &'static str, cx: &mut VisualTestContext) {
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).expect("a key"),
        });
    }

    /// PROTO-114: text goes to a desktop that asks for it while it has the keyboard, and to no other.
    #[gpui::test]
    fn clipboard_text_goes_to_the_desktop_that_has_the_keyboard(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-out");
        let (vnc, cx) = connected(cx, &lab, false);
        assert!(lab.request(0).clipboard);
        let h = lab.helper(0);
        copy("Привет", cx);
        feed(&h, &vnc, cx, [Event::ClipboardReady { asks: true }]);
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"], "nobody works in the tab");
        click(&vnc, cx);
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["?", "Привет"]);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.release_keyboard(cx)));
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"]);
        // Review REMOTE_DESKTOPS_CODE_R1 S3, S4: not what came onto the clipboard since, and a secret only by pasting.
        click(&vnc, cx);
        crossed(&h);
        copy("another", cx);
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"]);
        crate::rdp_view::mark_clipboard_secret(true);
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.release_keyboard(cx)));
        click(&vnc, cx);
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"]);
        cx.simulate_keystrokes("ctrl-v");
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["?", "another"]);
        crate::rdp_view::mark_clipboard_secret(false);
    }

    /// Review REMOTE_DESKTOPS_CODE_R1 M3: a server that can't ask gets text when it is pasted or sent; with the keyboard
    /// only where the session says so, and never over a line others can read.
    #[gpui::test]
    fn a_server_that_cant_ask_gets_text_only_from_the_user(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-latin");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        assert!(cx.debug_bounds("vnc-send-text").is_none());
        copy("Привет", cx);
        feed(&h, &vnc, cx, [Event::ClipboardReady { asks: false }]);
        let away = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.release_keyboard(cx)));
        };
        click(&vnc, cx);
        assert!(crossed(&h).is_empty(), "a click sends nothing");
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(crossed(&h), ["Привет"]);
        let encrypted = cx.update(|_, cx| {
            let v = vnc.read(cx);
            !v.session.as_ref().unwrap().sequence().unencrypted()
        });
        // Review REMOTE_DESKTOPS_CODE_R2: once for a connection after a paste, always after "Send clipboard".
        let warned = "others on the network can read";
        assert_eq!(notice(&vnc, cx).contains(warned), !encrypted);
        feed(&h, &vnc, cx, [Event::TextNotSent]);
        assert!(notice(&vnc, cx).contains("Western European"));
        copy("again", cx);
        cx.simulate_keystrokes("ctrl-v");
        assert_eq!(crossed(&h), ["again"]);
        assert!(!notice(&vnc, cx).contains(warned));
        copy("text", cx);
        away(cx);
        click_on("vnc-send-text", cx);
        assert_eq!(crossed(&h), ["text"]);
        assert_eq!(notice(&vnc, cx).contains(warned), !encrypted);
        assert!(notice(&vnc, cx).contains("Paste it there"));
        click_on("vnc-send-text", cx);
        assert_eq!(crossed(&h), ["text"], "again when asked to");
        // The session's own choice.
        cx.update(|_, cx| vnc.update(cx, |v, _| v.entry.desktop.clipboard_on_click = true));
        copy("more", cx);
        click(&vnc, cx);
        let unasked = crossed(&h);
        assert_eq!(unasked.is_empty(), !encrypted, "{unasked:?}");
        away(cx);
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.path = match encrypted {
                    true => v.path,
                    false => Path::TunnelLoopback,
                }
            })
        });
        copy("inside SSH", cx);
        click(&vnc, cx);
        assert_eq!(crossed(&h), ["inside SSH"]);
        away(cx);
        click_on("vnc-send-text", cx);
        crossed(&h);
        assert!(!notice(&vnc, cx).contains(warned), "SSH encrypts it");
        // PROD: never by a click, and several lines only at the second choice.
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.prod = true;
                v.entry.desktop.clipboard = Some(true);
            })
        });
        copy("one\ntwo", cx);
        click(&vnc, cx);
        assert!(crossed(&h).is_empty());
        click_on("vnc-send-text", cx);
        assert!(crossed(&h).is_empty());
        assert!(notice(&vnc, cx).contains("again within 5 s"));
        click_on("vnc-send-text", cx);
        assert_eq!(crossed(&h), ["one\ntwo"]);
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.view_only = true;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("vnc-send-text").is_none(), "view only");
    }

    /// PROTO-114: the desktop's text is put on the clipboard right after input in the tab; else it waits for a click, and
    /// it never goes back to the desktop it came from.
    #[gpui::test]
    fn the_desktops_text_cant_replace_the_clipboard_by_itself(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-in");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        copy("mine", cx);
        feed(
            &h,
            &vnc,
            cx,
            [Event::ClipboardReady { asks: true }, remote("theirs")],
        );
        assert_eq!(clip(cx).as_deref(), Some("mine"));
        click_on("vnc-copy-remote", cx);
        assert_eq!(clip(cx).as_deref(), Some("theirs"));
        assert!(cx.debug_bounds("vnc-copy-remote").is_none());
        crossed(&h);
        click(&vnc, cx);
        assert!(crossed(&h).is_empty(), "no echo");
        feed(&h, &vnc, cx, [remote("later")]);
        assert_eq!(clip(cx).as_deref(), Some("later"), "right after a click");
        feed(&h, &vnc, cx, [Event::RemoteTextTooLong]);
        assert!(notice(&vnc, cx).contains("1 MB"));
    }

    /// PROTO-114: PROD shares nothing unless the session says so; then its text is what the user pastes, and several lines
    /// need a second press.
    #[gpui::test]
    fn a_prod_desktop_gets_only_what_is_pasted(cx: &mut TestAppContext) {
        let lab = Lab::new("clip-prod");
        let (vnc, cx) = connected(cx, &lab, true);
        assert!(!lab.request(0).clipboard, "off for PROD");
        let h = lab.helper(0);
        let said = Event::CutTextDropped { count: 1, bytes: 3 };
        feed(&h, &vnc, cx, [said]);
        assert!(notice(&vnc, cx).contains("doesn't share"));
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| {
                v.entry.desktop.clipboard = Some(true);
                v.start(Attempt::New { arm: false }, window, cx);
            })
        });
        cx.run_until_parked();
        assert!(lab.request(1).clipboard, "the session's own choice");
        let h = lab.helper(1);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19])]);
        let there = [subtype(security::X509_NONE), verified(), up(Auth::X509None)];
        feed(&h, &vnc, cx, there);
        feed(&h, &vnc, cx, [Event::ClipboardReady { asks: true }]);
        copy("one\ntwo", cx);
        cx.update(|_, cx| vnc.update(cx, |v, _| v.view_only = false));
        click(&vnc, cx);
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"], "nothing was pasted");
        sent(&vnc, cx);
        cx.simulate_keystrokes("ctrl-v ctrl-v");
        assert!(notice(&vnc, cx).contains("press paste again"));
        assert!(
            !sent(&vnc, cx).iter().any(|c| c.contains("Key")),
            "held back"
        );
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"]);
        key_up("ctrl-v", cx);
        cx.simulate_keystrokes("ctrl-v");
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["?", "one\ntwo"]);
        copy("another", cx);
        feed(&h, &vnc, cx, [Event::NeedText]);
        assert_eq!(crossed(&h), ["-"], "not what was confirmed");
    }

    /// Issue #288: the pointer is nudged in an idle tab, a hidden one too; never in view only or with a button down, and
    /// a nudge is no input.
    #[gpui::test]
    fn keep_alive_nudges_an_idle_desktop_only(cx: &mut TestAppContext) {
        let lab = Lab::new("keep");
        let (vnc, cx) = connected(cx, &lab, false);
        let h = lab.helper(0);
        assert!(cx.debug_bounds("vnc-keep-alive").is_none());
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.entry.desktop.keep_alive_mins = Some(4);
                v.start_keep_alive(cx);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("vnc-keep-alive").is_some(),
            "the strip says so"
        );
        let nudges = || h.sent(|c| matches!(c, Command::Nudge));
        let wait = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_secs(4 * 60 + 1));
            cx.run_until_parked();
        };
        wait(cx);
        assert_eq!(nudges(), 1);
        assert!(cx.update(|_, cx| vnc.read(cx).last_input.is_none()));
        let tick = |every: u64, cx: &mut VisualTestContext| {
            cx.update(|_, cx| vnc.update(cx, |v, _| v.keep_alive_tick(Duration::from_secs(every))));
        };
        tick(240, cx);
        assert_eq!(nudges(), 1, "one just went");
        show(&vnc, cx, false);
        tick(0, cx);
        assert_eq!(nudges(), 2, "a hidden tab too");
        cx.update(|_, cx| vnc.update(cx, |v, _| v.view_only = true));
        tick(0, cx);
        assert_eq!(nudges(), 2, "view only sends nothing");
    }

    /// PROTO-114: at a size of its own the desktop follows the pointer, and a click hits what is drawn below it.
    #[gpui::test]
    fn a_zoomed_desktop_is_moved_by_the_pointer(cx: &mut TestAppContext) {
        let lab = Lab::new("zoom");
        let (vnc, cx) = connected(cx, &lab, false);
        click_on("vnc-size", cx);
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| {
                v.set_zoom(Some(200), cx);
                v.after_menu_item(window, cx);
            })
        });
        cx.run_until_parked();
        let (b, fits) = cx.update(|_, cx| {
            let v = vnc.read(cx);
            (v.bounds.get(), v.device.get())
        });
        assert!(fits > 0.0);
        let hit = |at: gpui::Point<Pixels>, cx: &mut VisualTestContext| {
            cx.simulate_mouse_move(at, None, gpui::Modifiers::none());
            sent(&vnc, cx);
            cx.simulate_mouse_down(at, MouseButton::Left, gpui::Modifiers::none());
            cx.simulate_mouse_up(at, MouseButton::Left, gpui::Modifiers::none());
            sent(&vnc, cx).join(" ")
        };
        let first = hit(b.origin + gpui::point(px(0.5), px(0.5)), cx);
        assert!(first.contains("x: 0, y: 0"), "{first}");
        let last = hit(b.bottom_right() - gpui::point(px(0.5), px(0.5)), cx);
        assert!(last.contains("x: 1279, y: 719"), "{last}");
        cx.simulate_resize(gpui::size(px(500.0), px(400.0)));
        cx.run_until_parked();
        click_on("vnc-more", cx);
        assert!(cx.update(|_, cx| vnc.read(cx).menu == Some(Menu::More)));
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

    /// The right and the middle button give no button the keyboard: Enter is still Cancel, not "Trust once".
    #[gpui::test]
    fn only_the_left_button_gives_a_button_the_keyboard(cx: &mut TestAppContext) {
        let lab = Lab::new("trust-right");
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
        for button in [MouseButton::Right, MouseButton::Middle] {
            let at = cx.debug_bounds("vnc-card-button-1").expect("Trust once");
            cx.simulate_mouse_down(at.center(), button, gpui::Modifiers::none());
            cx.simulate_mouse_up(at.center(), button, gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(focused(&vnc, cx, 0), "{button:?}: Cancel is focused");
        }
        press_enter(cx);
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
        assert_eq!(cx.update(|_, cx| vnc.read(cx).card_note), Some(asks_else()));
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

    /// Review MAC_SIGN_IN_HYPERV_R1, A-M1: "don't show this again" ticked on the ordinary card, then the server stops
    /// waiting and asks for a Mac's account: that card comes without a tick, and Continue sends nothing.
    #[gpui::test]
    fn a_tick_of_another_card_is_none_on_a_macs(cx: &mut TestAppContext) {
        let lab = Lab::new("mac-tick");
        let (vnc, cx) = view(cx, &lab, entry(false));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.mac_account = true));
        show(&vnc, cx, true);
        // The Continue button, by the keyboard: a restart needs the window.
        let press = |cx: &mut VisualTestContext| {
            cx.update(|window, cx| {
                let go = vnc.read(cx).stops[1].clone();
                window.focus(&go, cx);
            });
            press_enter(cx);
        };
        let h0 = lab.helper(0);
        feed(&h0, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        cx.update(|_, cx| vnc.update(cx, |v, _| v.plain_ok = true));
        let gone = fail(FailPhase::Negotiate, FailKind::ClosedBeforeConnected, 3);
        feed(&h0, &vnc, cx, [gone]);
        exits(&h0, &vnc, cx);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted), "it stays");
        press(cx);
        cx.run_until_parked();
        assert_eq!(lab.dialled(), 2);
        let h1 = lab.helper(1);
        feed(&h1, &vnc, cx, [offer(security::APPLE_DH, &[30])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        let ticks = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| (vnc.read(cx).plain_ok, vnc.read(cx).mac_ok))
        };
        assert_eq!(ticks(cx), (false, false));
        press(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert_eq!(h1.sent(|c| matches!(c, Command::Go { .. })), 0);
        // The other way round: the Mac's tick says nothing about a server without TLS.
        cx.update(|_, cx| vnc.update(cx, |v, _| v.mac_ok = true));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
        cx.run_until_parked();
        let h2 = lab.helper(2);
        feed(&h2, &vnc, cx, [offer(security::VNC_AUTH, &[2])]);
        assert_eq!(ticks(cx), (false, false));
        press(cx);
        feed(&h2, &vnc, cx, [asks(CredentialKind::Password)]);
        press_enter(cx);
        feed(&h2, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert_eq!(lab.recorded(), None);
        assert!(!mac_agreed(&lab.records(), None, "192.0.2.20", VNC_PORT));
    }

    /// The same review: the SSH server's own port asks as well, once for a session and on PROD each time.
    #[gpui::test]
    fn a_mac_behind_ssh_is_asked_about_too(cx: &mut TestAppContext) {
        for prod in [false, true] {
            let lab = Lab::new(if prod { "mac-ssh-prod" } else { "mac-ssh" });
            let (vnc, cx) = view(cx, &lab, entry(false));
            cx.update(|_, cx| vnc.update(cx, |v, _| v.mac_account = true));
            show(&vnc, cx, true);
            cx.update(|_, cx| {
                vnc.update(cx, |v, _| {
                    v.path = Path::TunnelLoopback;
                    v.prod = prod;
                })
            });
            let h = lab.helper(0);
            feed(&h, &vnc, cx, [offer(security::APPLE_DH, &[30])]);
            assert!(matches!(phase(&vnc, cx), Phase::Unencrypted), "{prod}");
            assert!(cx.update(|_, cx| vnc.read(cx).tick_shown()));
            cx.update(|_, cx| {
                vnc.update(cx, |v, cx| {
                    v.submit_unencrypted(cx);
                    assert!(matches!(v.phase, Phase::Unencrypted), "no tick, no go");
                    v.mac_ok = true;
                    v.submit_unencrypted(cx);
                })
            });
            feed(&h, &vnc, cx, [asks(CredentialKind::UserPassword)]);
            cx.simulate_input("anna");
            cx.simulate_keystrokes("tab");
            cx.simulate_input("pw");
            press_enter(cx);
            feed(&h, &vnc, cx, [up(Auth::MacAccount)]);
            assert!(matches!(phase(&vnc, cx), Phase::Connected));
            let kept = mac_agreed(&lab.records(), None, "192.0.2.20", VNC_PORT);
            assert_eq!(kept, !prod, "PROD is asked each time");
        }
    }

    /// Review REMOTE_DESKTOPS_2_R2, R2-M1: until a real Mac has shown a picture, no attempt allows a Mac's account, with a
    /// user name in the session or without.
    #[gpui::test]
    fn no_attempt_allows_a_mac_account_yet(cx: &mut TestAppContext) {
        let lab = Lab::new("mac-off");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        assert_eq!(lab.dialled(), 1);
        assert_eq!(lab.request(0).allowed, WITHOUT_TLS_TOO);
    }

    /// A Mac's account goes out only after the tick, and the tick is for this address. Cancel is the first button.
    #[gpui::test]
    fn a_mac_gets_no_password_before_the_tick(cx: &mut TestAppContext) {
        let lab = Lab::new("mac");
        let agreed = |lab: &Lab| mac_agreed(&lab.records(), None, "192.0.2.20", VNC_PORT);
        let (vnc, cx) = view(cx, &lab, entry(false));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.mac_account = true));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::APPLE_DH, &[30, 2])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert!(cx.update(|_, cx| vnc.read(cx).tick_shown()));
        let press = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.submit_unencrypted(cx)))
        };
        press(cx);
        assert!(
            matches!(phase(&vnc, cx), Phase::Unencrypted),
            "no tick, no go"
        );
        cx.update(|_, cx| vnc.update(cx, |v, _| v.mac_ok = true));
        press(cx);
        feed(&h, &vnc, cx, [asks(CredentialKind::UserPassword)]);
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(!agreed(&lab), "not before it worked");
        // Too long for Apple's field: refused here, not cut.
        cx.simulate_input("anna");
        cx.simulate_keystrokes("tab");
        assert!(password_focused(&vnc, cx));
        cx.simulate_input(&"x".repeat(MAC_FIELD + 1));
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Password(_)));
        assert!(cx.update(|_, cx| vnc.read(cx).card_error.is_some()));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.password.update(cx, |p, cx| p.clear(cx))));
        cx.simulate_input("pw");
        press_enter(cx);
        feed(&h, &vnc, cx, [up(Auth::MacAccount)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        assert!(agreed(&lab));
        assert_eq!(lab.recorded(), None, "nothing about other sign-ins");
        // The next time it isn't asked; after "Forget" it is.
        let again = |cx: &mut VisualTestContext, i: usize| {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
            cx.update(|window, cx| vnc.update(cx, |v, cx| v.press(Button::Reconnect, window, cx)));
            cx.run_until_parked();
            feed(&lab.helper(i), &vnc, cx, [offer(security::APPLE_DH, &[30])]);
        };
        again(cx, 1);
        assert!(matches!(phase(&vnc, cx), Phase::Connecting(_)));
        forget_tls_in(Some(&lab.records()), None, None, "192.0.2.20", VNC_PORT).unwrap();
        again(cx, 2);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
    }

    /// "Don't show this again" for a server without TLS says nothing about a Mac's password.
    #[gpui::test]
    fn plain_ok_isnt_a_leave_for_a_macs_password(cx: &mut TestAppContext) {
        let lab = Lab::new("mac-plain");
        lab.record(Word::PlainOk);
        let (vnc, cx) = view(cx, &lab, entry(false));
        cx.update(|_, cx| vnc.update(cx, |v, _| v.mac_account = true));
        show(&vnc, cx, true);
        feed(&lab.helper(0), &vnc, cx, [offer(security::APPLE_DH, &[30])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
    }

    /// Issue #445 (review M1): the card for a server that refused to start TLS has the same working button.
    #[gpui::test]
    fn connect_without_tls_works_after_a_refused_tls_start(cx: &mut TestAppContext) {
        let lab = Lab::new("tls-refused");
        let (vnc, cx) = view(cx, &lab, entry(false));
        show(&vnc, cx, true);
        let h = lab.helper(0);
        feed(&h, &vnc, cx, [offer(security::VENCRYPT, &[19, 2])]);
        let f = failed_frame(
            FailPhase::Negotiate,
            FailKind::VeNCryptNotStarted,
            [0; 10],
            b"Couldn't load certificate",
        );
        feed(&h, &vnc, cx, [Event::decode(f[4], &f[5..]).unwrap()]);
        match phase(&vnc, cx) {
            Phase::Ended { card, detail } => {
                assert!(card.buttons.contains(&Button::ConnectWithoutTls));
                assert!(card.body.contains("under Details"), "{}", card.body);
                assert_eq!(detail.as_deref(), Some("Couldn't load certificate"));
            }
            p => panic!("{p:?}"),
        }
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| v.press(Button::ConnectWithoutTls, window, cx))
        });
        cx.run_until_parked();
        assert_eq!(
            lab.request(1).allowed,
            allowed::VNC_AUTH,
            "no TLS this time"
        );
        let h = lab.helper(1);
        feed(&h, &vnc, cx, [offer(security::VNC_AUTH, &[19, 2])]);
        assert!(matches!(phase(&vnc, cx), Phase::Unencrypted));
        assert_eq!(lab.recorded(), None, "no record from this path");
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
        assert_eq!(lab.request(0).allowed, WITHOUT_TLS_TOO);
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
        // BUG-314: opening the session goes to a new tab meanwhile.
        let at = |e: &Entry, cx: &mut VisualTestContext| {
            cx.update(|_, cx| vnc.read(cx).is_live() && vnc.read(cx).leads_there(e, None))
        };
        assert!(!at(&e, cx) && at(&entry(false), cx));
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.disconnect(cx)));
        cx.run_until_parked();
        press_enter(cx);
        let r = lab.request(1);
        assert_eq!((r.host.as_str(), r.port), ("192.0.2.21", 5901));
        assert!(at(&e, cx) && !at(&entry(false), cx));
        assert_eq!(r.allowed, allowed::TLS);
    }

    /// BUG-315: a session edited to lead elsewhere took PROD off the tab that was still on the PROD computer. After the
    /// end it stays, as a retry goes to that computer; Reconnect goes to the new one, by the rules of that one.
    #[gpui::test]
    fn a_session_that_leads_elsewhere_takes_no_prod_off_a_running_connection(
        cx: &mut TestAppContext,
    ) {
        let lab = Lab::new("moved-prod");
        let (vnc, cx) = view(cx, &lab, entry(true));
        let is = |cx: &mut VisualTestContext| {
            cx.update(|_, cx| (vnc.read(cx).is_prod(), vnc.read(cx).environment()))
        };
        let set = |e: &Entry, cx: &mut VisualTestContext| {
            cx.update(|_, cx| vnc.update(cx, |v, cx| v.set_entry(e, None, cx)));
        };
        cx.update(|_, cx| vnc.update(cx, |v, _| v.connected_for_test()));
        set(&entry(false), cx);
        assert_eq!(is(cx), (false, None), "the same computer");
        set(&entry(true), cx);
        let mut moved = entry(false);
        moved.host = "192.0.2.21".into();
        moved.environment = Some("lab".into());
        let prod = (true, Some("prod".to_string()));
        for _ in 0..2 {
            set(&moved, cx);
            assert_eq!(is(cx), prod);
        }
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.ended_for_test(ended_card("Gone", "gone", &[Button::Reconnect]), cx)
            })
        });
        set(&moved, cx);
        assert_eq!(is(cx), prod, "a retry goes to the old one");
        let dials = lab.dialled();
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.reconnect(false, window, cx)));
        cx.run_until_parked();
        assert_eq!(is(cx), (false, Some("lab".into())));
        assert_eq!(lab.dialled(), dials + 1, "no start card of a PROD computer");
        assert_eq!(lab.request(dials).host, "192.0.2.21");
    }

    /// The tunnel session the tests use: SSH to a documentation address, with the system's ssh.
    #[cfg(unix)]
    fn via_entry(prod: bool) -> Entry {
        let ssh = myxterm_sessions::SshOptions {
            engine: Some(myxterm_sessions::Engine::System),
            ..Default::default()
        };
        Entry {
            ssh,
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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

    /// PROTO-113, MAS-001: MyXterm's own engine on the way. Nothing starts before the PROD arm, no program is started, the
    /// helper waits for the open way, and the failure is on the same card as ssh's.
    #[cfg(unix)]
    #[gpui::test]
    fn the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed(cx: &mut TestAppContext) {
        let lab = Lab::new("tunnel-inside");
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut via = via_entry(true);
        via.host = "127.0.0.1".into();
        via.port = Some(free.local_addr().unwrap().port());
        via.user = Some("nobody".into());
        via.ssh.engine = Some(myxterm_sessions::Engine::Builtin);
        drop(free);
        let (vnc, cx) = tunnel_view(
            cx,
            &lab,
            tunnelled(false),
            Some(via),
            "exit 0",
            Duration::from_secs(30),
        );
        show(&vnc, cx, true);
        press_enter(cx);
        assert!(matches!(phase(&vnc, cx), Phase::Start), "one press arms");
        assert_eq!(lab.dialled(), 0, "nothing before the arm");
        press_enter(cx);
        until(&vnc, cx, "the tunnel card", |v| {
            matches!(v.phase, Phase::Ended { .. })
        });
        let (card, _) = ended_card_of(&vnc, cx);
        assert_eq!(card.title, "SSH tunnel could not connect");
        assert!(
            card.body.contains("refused the connection"),
            "{}",
            card.body
        );
        assert_eq!(lab.dialled(), 0, "the way never opened");
        assert_eq!(ssh_runs(&lab).len(), 0, "no program");
    }

    /// PROTO-113: where nobody chose the system's ssh and it doesn't know the server's key, MyXterm's own sign-in goes on;
    /// a key that changed ends it.
    #[cfg(unix)]
    #[gpui::test]
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
    fn an_unchosen_ssh_goes_on_with_the_own_sign_in(cx: &mut TestAppContext) {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let unknown = "'Host key verification failed.'";
        // The last one: ~/.ssh/config gives the session's host another address (review M1).
        for (name, host, said, body, runs) in [
            ("unknown", "127.0.0.1", unknown, "refused the connection", 2),
            ("elsewhere", "10.8.0.5", unknown, "nobody@10.8.0.5:", 2),
            (
                "changed",
                "127.0.0.1",
                "'@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @' 'Host key verification failed.'",
                "different host key",
                1,
            ),
        ] {
            let lab = Lab::new(&format!("goes-on-{name}"));
            let mut via = via_entry(false);
            via.host = "127.0.0.1".into();
            via.port = Some(port);
            via.user = Some("nobody".into());
            via.ssh.engine = None;
            let (vnc, cx) = tunnel_view(
                cx,
                &lab,
                tunnelled(false),
                Some(via),
                &format!(
                    "if [ \"$1\" = -G ]; then printf 'user nobody\\nhostname {host}\\nport {port}\\n'; exit 0; fi\n\
                     printf '%s\\n' {said} >&2; exit 255"
                ),
                Duration::from_secs(30),
            );
            show(&vnc, cx, true);
            until(&vnc, cx, "the end", |v| {
                matches!(v.phase, Phase::Ended { .. })
            });
            let (card, _) = ended_card_of(&vnc, cx);
            assert!(card.body.contains(body), "{name}: {}", card.body);
            assert_eq!(ssh_runs(&lab).len(), runs, "{name}");
        }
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
        let mut cases = vec![
            ("gone", None, "no longer exists"),
            ("not-ssh", Some(not_ssh), "is not an SSH session"),
        ];
        // MyXterm's own engine, the App Store edition's only one, goes through a proxy.
        if !crate::edition::STORE {
            cases.push(("proxied", Some(proxied), "goes through a proxy"));
        }
        for (name, via, why) in cases {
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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
    #[cfg_attr(
        feature = "mac-app-store",
        ignore = "a script stands in for ssh; this edition's own: the_built_in_tunnel_waits_for_the_arm_and_says_why_it_failed"
    )]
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

    /// BUG-329.
    #[gpui::test]
    fn a_modifier_tapped_alone_is_released_at_once(cx: &mut TestAppContext) {
        let lab = Lab::new("tap");
        let (vnc, cx) = connected(cx, &lab, false);
        click(&vnc, cx);
        sent(&vnc, cx);
        cx.simulate_modifiers_change(gpui::Modifiers::shift());
        cx.simulate_modifiers_change(gpui::Modifiers::none());
        let out = sent(&vnc, cx);
        assert_eq!(out.len(), 2, "{out:?}");
        assert!(out[1].contains("down: false"), "{out:?}");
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

    /// BUG-328: the next connection's sizes count from the start, so tiles left over would pass for its own.
    #[gpui::test]
    fn the_next_vnc_connection_draws_nothing_of_the_last_one(cx: &mut TestAppContext) {
        let lab = Lab::new("next-picture");
        let (vnc, cx) = connected(cx, &lab, false);
        let mut fb = myxterm_remote_display::Framebuffer::default();
        fb.resize(256, 256).expect("size");
        cx.update(|_, cx| {
            vnc.update(cx, |v, _| {
                v.add_tile_for_test(
                    &fb,
                    Rect {
                        x: 0,
                        y: 0,
                        w: 256,
                        h: 256,
                    },
                )
            })
        });
        exits(&lab.helper(0), &vnc, cx);
        assert!(matches!(phase(&vnc, cx), Phase::Ended { .. }));
        assert_eq!(cx.update(|_, cx| vnc.read(cx).tiles.len()), 0);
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
        assert_eq!(lab.request(0).allowed, WITHOUT_TLS_TOO);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).path), policy::Path::Direct);
        assert_eq!(cx.update(|_, cx| vnc.read(cx).via.clone()), None);
    }

    /// A made-up server with a running machine "web"; its VNC server says `RFB` first.
    #[cfg(unix)]
    fn console_server() -> myxterm_virt::fake::Fake {
        myxterm_virt::fake::fake(|what| match what {
            w if w.contains("/status/current") => {
                (200, r#"{"data":{"name":"web","status":"running"}}"#.into())
            }
            w if w.contains("/vncproxy?") => (
                200,
                r#"{"data":{"port":5901,"ticket":"PVEVNC:1","password":"p4ss"}}"#.into(),
            ),
            w if w.contains("/vncwebsocket?") => (101, "RFB 003.008\n".into()),
            _ => (404, String::new()),
        })
    }

    /// `opens`: how often a console was asked for. A name other than "web" isn't there any more.
    #[cfg(unix)]
    fn console_view<'a>(
        cx: &'a mut TestAppContext,
        lab: &Lab,
        server: &myxterm_virt::fake::Fake,
        name: &'static str,
        prod: bool,
    ) -> (
        Entity<VncView>,
        Arc<std::sync::atomic::AtomicUsize>,
        &'a mut VisualTestContext,
    ) {
        cx.executor().allow_parking();
        let guest = myxterm_virt::fake::inventory(
            r#"{"data":[{"type":"qemu","node":"pve-1","vmid":165,"name":"web","status":"running"}]}"#,
        )
        .guests[0]
            .id
            .clone();
        let (addr, pin) = (server.addr, server.pin);
        let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = opens.clone();
        let screen = Screen {
            what: "VM 165 \u{b7} web".into(),
            server: "lab".into(),
            open: Arc::new(move || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let at = myxterm_virt::At {
                    kind: myxterm_virt::Kind::Proxmox,
                    host: myxterm_virt::fake::HOST.into(),
                    port: 8006,
                    trust: myxterm_tlstrust::Trust::Platform,
                    pin: Some(pin),
                    connect_to: Some(addr),
                };
                let secret = "0".repeat(36);
                let token = myxterm_virt::Token::new("ops@pve!myxterm", &secret).expect("a token");
                (myxterm_virt::Client::new(at, token).console(&guest, name))
                    .map_err(|_| "it is another one".to_owned())
            }),
        };
        let mut e = entry(prod);
        e.id = String::new();
        let dial = lab.dial();
        cx.update(|cx| cx.bind_keys(crate::key_bindings()));
        let (host, cx) = cx.add_window_view(move |window, cx| Host {
            vnc: cx.new(|cx| VncView::screen(&e, screen, Some(dial), window, cx)),
        });
        cx.simulate_resize(gpui::size(px(1280.0), px(720.0)));
        let vnc = host.read_with(cx, |h, _| h.vnc.clone());
        cx.update(|window, cx| {
            window.activate_window();
            window.focus(&vnc.focus_handle(cx), cx);
        });
        cx.run_until_parked();
        (vnc, opens, cx)
    }

    #[cfg(unix)]
    fn opened(vnc: &Entity<VncView>, cx: &mut VisualTestContext) {
        until(vnc, cx, "the machine's first words", |v| {
            v.tunnel.as_ref().is_some_and(|t| t.first_byte())
        });
    }

    /// VIRT-001: the engine gets no address and speaks nothing but the console's own sign-in, which nobody types; the
    /// plate names the server, and closing the tab ends the way to the machine.
    #[cfg(unix)]
    #[gpui::test]
    fn a_console_signs_in_by_itself_and_names_its_server(cx: &mut TestAppContext) {
        let (lab, server) = (Lab::new("console"), console_server());
        let (vnc, _, cx) = console_view(cx, &lab, &server, "web", false);
        show(&vnc, cx, true);
        opened(&vnc, cx);
        let r = lab.request(0);
        assert_eq!(
            (r.transport, r.host.as_str(), r.tls_name.as_str()),
            (Transport::Relay, "", "console")
        );
        assert_eq!((r.allowed, r.pin), (allowed::VNC_AUTH, None));
        let h = lab.helper(0);
        feed(
            &h,
            &vnc,
            cx,
            [offer(security::VNC_AUTH, &[security::VNC_AUTH])],
        );
        feed(&h, &vnc, cx, [asks(CredentialKind::Password)]);
        assert!(!matches!(phase(&vnc, cx), Phase::Password(_)));
        let sent: Vec<String> = (h.sent.borrow().iter())
            .filter_map(|c| match c {
                Command::Credentials {
                    user: None,
                    password,
                    ..
                } => Some(password.expose().to_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(sent, ["p4ss"]);
        feed(&h, &vnc, cx, [up(Auth::VncAuth)]);
        assert!(matches!(phase(&vnc, cx), Phase::Connected));
        vnc.read_with(cx, |v, _| {
            assert_eq!(v.security_plate().0, "TLS to lab");
            assert_eq!(v.close_label(), "VM 165 \u{b7} web (VNC, lab)");
        });
        assert!(lab.recorded().is_none());
        let console = cx.update(|_, cx| vnc.read(cx).relays_for_test.borrow()[0].clone());
        drop(vnc);
        cx.deactivate_window();
        cx.update(|window, _| window.remove_window());
        cx.run_until_parked();
        assert!(h.stopped.get());
        console.wire().helper_gone();
        for _ in 0..1000 {
            if server.open.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the way to the machine is still open");
    }

    /// By hand, with a real server and a built engine: MYX_PVE_HOST, MYX_PVE_TOKEN, MYX_PVE_SECRET, MYX_PVE_CONSOLE (the
    /// numbers of running guests), MYXTERM_VNC_ENGINE, MYX_SHOTS (a folder for what the screens show). Types one line
    /// into each: only for guests that are there for tests, and that stand still at a prompt which shows what is typed.
    #[cfg(unix)]
    #[gpui::test]
    #[ignore = "needs a Proxmox server: MYX_PVE_HOST"]
    fn lab_a_real_console_is_drawn_and_takes_keys(cx: &mut TestAppContext) {
        use myxterm_virt as virt;
        cx.executor().allow_parking();
        cx.update(|cx| cx.bind_keys(crate::key_bindings()));
        let var = |n: &str| std::env::var(n).unwrap_or_else(|_| panic!("{n}"));
        let client = |pin| {
            let at = virt::At {
                kind: virt::Kind::Proxmox,
                host: var("MYX_PVE_HOST"),
                port: virt::PROXMOX_PORT,
                trust: myxterm_tlstrust::Trust::Platform,
                pin,
                connect_to: None,
            };
            let token = virt::Token::new(&var("MYX_PVE_TOKEN"), &var("MYX_PVE_SECRET"));
            virt::Client::new(at, token.expect("a token"))
        };
        let Err(virt::Trouble::Untrusted(now)) = client(None).inventory() else {
            panic!("its own certificate")
        };
        let pin = Some(virt::CertPin(now.sha256));
        let all = client(pin).inventory().expect("the list").guests;
        for number in var("MYX_PVE_CONSOLE").split_whitespace() {
            let g = (all.iter()).find(|g| g.id.number().to_string() == number);
            let g = g.expect("there").clone();
            let c = client(pin);
            let screen = Screen {
                what: number.into(),
                server: "lab".into(),
                open: Arc::new(move || c.console(&g.id, &g.name).map_err(|e| format!("{e:?}"))),
            };
            let e = entry(false);
            let (host, cx) = cx.add_window_view(move |window, cx| Host {
                vnc: cx.new(|cx| VncView::screen(&e, screen, None, window, cx)),
            });
            let vnc = host.read_with(cx, |h, _| h.vnc.clone());
            let start = Instant::now();
            show(&vnc, cx, true);
            let shot = |n: &str, cx: &mut VisualTestContext| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
                    cx.run_until_parked();
                    std::thread::sleep(Duration::from_millis(10));
                }
                let (w, h, px) = vnc
                    .read_with(cx, |v, _| {
                        let s = v.session.as_ref().expect("connected");
                        s.with_framebuffer(|fb| (fb.width(), fb.height(), fb.data().to_vec()))
                    })
                    .expect("a picture");
                let px: Vec<u8> = (px.as_chunks::<4>().0.iter())
                    .flat_map(|[b, g, r, _]| [*r, *g, *b, 255])
                    .collect();
                let file =
                    std::path::Path::new(&var("MYX_SHOTS")).join(format!("{number}-{n}.png"));
                let img = image::RgbaImage::from_raw(w.into(), h.into(), px.clone());
                img.expect("its size").save(file).expect("saved");
                println!(
                    "{number} {n}: {w} x {h}, {:?} since the start",
                    start.elapsed()
                );
                px
            };
            let steps = RefCell::new(String::new());
            until(&vnc, cx, "connected", |v| {
                // Every step once: where it stops says what is wrong.
                let first = v.tunnel.as_ref().is_some_and(|t| t.first_byte());
                let now = format!("{:?}, the machine spoke: {first}", v.phase);
                if *steps.borrow() != now {
                    println!("{number}: {:?} {now}", start.elapsed());
                    *steps.borrow_mut() = now;
                }
                assert!(!matches!(v.phase, Phase::Ended { .. }));
                matches!(v.phase, Phase::Connected) && v.remote.0 > 0
            });
            // The first Enter only takes control; it isn't sent.
            cx.update(|window, cx| {
                window.activate_window();
                window.focus(&vnc.focus_handle(cx), cx);
            });
            cx.simulate_keystrokes("enter");
            assert!(vnc.read_with(cx, |v, _| v.captured), "in control");
            // More than a blinking cursor (9 x 16 pixels).
            let typed = |a: &[u8], b: &[u8]| {
                let (a, b) = (a.as_chunks::<4>().0, b.as_chunks::<4>().0);
                let n = a.iter().zip(b).filter(|(a, b)| a != b).count();
                println!("{number}: {n} pixels differ");
                n > 144 || a.len() != b.len()
            };
            let before = shot("before", cx);
            for key in ["m", "x", "enter"] {
                cx.simulate_keystrokes(key);
            }
            let mut now = shot("after", cx);
            assert!(typed(&before, &now), "the keys arrived");
            // MYX_IDLE: seconds nobody touches it; then it must still take a key (review PROXMOX_CONSOLE_R1 S6).
            if let Some(idle) = std::env::var("MYX_IDLE").ok().and_then(|s| s.parse().ok()) {
                let until = Instant::now() + Duration::from_secs(idle);
                while Instant::now() < until {
                    cx.update(|_, cx| vnc.update(cx, |v, cx| v.pump(cx)));
                    cx.run_until_parked();
                    std::thread::sleep(Duration::from_millis(50));
                }
                assert!(matches!(phase(&vnc, cx), Phase::Connected));
                let idle = shot("idle", cx);
                println!("{number}: changed by itself: {}", typed(&now, &idle));
                now = idle;
                for key in ["i", "d", "enter"] {
                    cx.simulate_keystrokes(key);
                }
                assert!(typed(&now, &shot("key", cx)), "a key after it");
            }
            show(&vnc, cx, false);
            cx.update(|window, _| window.remove_window());
            cx.run_until_parked();
        }
    }

    /// No console: the card says why, offers no session to edit and no other program, and Reconnect asks anew.
    #[cfg(unix)]
    #[gpui::test]
    fn without_a_console_the_card_says_why(cx: &mut TestAppContext) {
        let (lab, server) = (Lab::new("no-console"), console_server());
        let (vnc, opens, cx) = console_view(cx, &lab, &server, "db", false);
        show(&vnc, cx, true);
        let ended = |v: &VncView| matches!(v.phase, Phase::Ended { .. });
        until(&vnc, cx, "the card", ended);
        let (card, _) = ended_card_of(&vnc, cx);
        assert_eq!(card.body, "it is another one");
        assert_eq!(card.buttons, [Button::Reconnect, Button::Close]);
        press_enter(cx);
        until(&vnc, cx, "the second try", |v| {
            ended(v) && opens.load(std::sync::atomic::Ordering::SeqCst) == 2
        });
    }

    /// A PROD machine: nothing is asked before the second press; a server that wants a user name is not answered.
    #[cfg(unix)]
    #[gpui::test]
    fn a_production_console_waits_and_only_its_own_password_is_given(cx: &mut TestAppContext) {
        let (lab, server) = (Lab::new("prod-console"), console_server());
        let (vnc, opens, cx) = console_view(cx, &lab, &server, "web", true);
        show(&vnc, cx, true);
        press_enter(cx);
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 0);
        cx.executor().advance_clock(Duration::from_secs(1));
        press_enter(cx);
        opened(&vnc, cx);
        let h = lab.helper(0);
        feed(
            &h,
            &vnc,
            cx,
            [offer(security::VNC_AUTH, &[security::VNC_AUTH])],
        );
        feed(&h, &vnc, cx, [asks(CredentialKind::UserPassword)]);
        assert_eq!(h.sent(|c| matches!(c, Command::Credentials { .. })), 0);
        assert!(matches!(phase(&vnc, cx), Phase::Ended { .. }));
    }
}
