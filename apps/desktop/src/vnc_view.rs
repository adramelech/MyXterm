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

use crate::remote_view::capture::{is_release_chord, mods, os_reserved, plain_tab};
use crate::remote_view::chrome::{self, strip_button};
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
use myxterm_sessions::{Entry, VNC_PORT};
use myxterm_tlstrust::{CertInfo, CertPin};
use myxterm_vnc::input::{Keyboard, Mouse, button as mouse_button, is_text_key};
use myxterm_vnc::policy::{self, Button, Card, CardKind, Narrowed, Question};
use myxterm_vnc::proto::{
    CredentialKind, DEFAULT_MAX_PIXELS, Event, FailKind, MAX_PIXELS, MAX_SIDE, Request, Secret,
    Stage, Transport, security,
};
use myxterm_vnc::records::{Records, Word};
use myxterm_vnc::sequence::{Route, Sequence};
use myxterm_vnc::session::Session;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub use crate::remote_view::capture::RELEASE_CHORD;

/// How long the first press of a PROD confirmation stays armed.
const ARM: Duration = Duration::from_secs(5);
/// The slot in `VncView::stops` of the first-unencrypted card's tick (the buttons use the slots from 0).
const TICK: usize = 7;
/// The bell plate shows this long, at most once per this interval (no animation: reduced motion is respected).
const BELL: Duration = Duration::from_millis(1500);

/// The per-host record of which identities used TLS, next to the pins. None in demo mode (nothing is written).
pub(crate) fn records_path() -> Option<std::path::PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join("vnc_security.txt"))
}

fn pins_path() -> Option<std::path::PathBuf> {
    if std::env::var_os("MYXTERM_DEMO").is_some() {
        return None;
    }
    myxterm_sessions::data_dir().map(|d| d.join("cert_pins.txt"))
}

/// What MyXterm remembers about a direct VNC identity's TLS, for the session editor (VNC-UI-R4 B2, M2).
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

pub(crate) fn tls_known(host: &str, port: u16) -> TlsKnown {
    let mut k = TlsKnown::default();
    if let Some(p) = records_path() {
        match Records::open(&p).map(|r| r.lookup(None, host, port)) {
            Ok(Ok(w)) => {
                k.tls = w == Some(Word::Tls);
                k.plain_ok = w == Some(Word::PlainOk);
            }
            _ => k.unreadable = true,
        }
    }
    if let Some(p) = pins_path() {
        match crate::rdp_view::pin_in_scope(&p, myxterm_vnc::PIN_SCOPE, host, port) {
            Ok(pin) => k.pinned = pin.is_some(),
            Err(_) => k.unreadable = true,
        }
    }
    k
}

/// "Forget TLS record…": removes the identity's record word (and its damaged lines) and its VNC pin. Never for
/// PROD (the editor doesn't offer it).
pub(crate) fn forget_tls(host: &str, port: u16) -> Result<(), String> {
    if let Some(p) = records_path() {
        Records::open(&p)
            .and_then(|mut r| r.forget(None, host, port))
            .map_err(|e| format!("the TLS record couldn't be changed: {e}"))?;
    }
    if let Some(p) = pins_path() {
        myxterm_tlstrust::pins::PinStore::open(&p)
            .and_then(|mut s| s.remove(myxterm_vnc::PIN_SCOPE, host, port))
            .map_err(|e| format!("the trusted certificate couldn't be removed: {e}"))?;
    }
    Ok(())
}

/// How much of the identity strip fits (VNC-UI-R4 M8): at `Full` everything; `Compact` drops the "VNC · built-in"
/// label and shortens the capture hint; at `Overflow` the buttons fold into "⋯".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StripLevel {
    Full,
    Compact,
    Overflow,
}

pub(crate) fn strip_level(width: f32) -> StripLevel {
    if width >= 820.0 {
        StripLevel::Full
    } else if width >= 560.0 {
        StripLevel::Compact
    } else {
        StripLevel::Overflow
    }
}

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
    /// Close this tab (through the workspace's close, which asks for a live session).
    Close,
}

pub struct VncView {
    entry: Entry,
    host: String,
    port: u16,
    prod: bool,
    focus: FocusHandle,
    phase: Phase,
    session: Option<Session<myxterm_vnc::Client>>,
    /// Why this attempt's allowed set is narrowed, for the cards.
    narrowed: Narrowed,
    /// The record for this identity when the attempt started.
    record: Option<Word>,
    /// The first-unencrypted card's "don't ask again" tick.
    plain_ok: bool,
    /// The certificate this connection verified (TLS only).
    verified: Option<[u8; 32]>,
    /// The next attempt with the larger desktop limit ("Reconnect once with the larger limit").
    larger_once: bool,
    /// The request "Trust" or "Connect without TLS…" starts, prepared when the card came.
    retry: Option<Request>,
    /// The card's answer restarts the connection at the next frame (it needs the window).
    pending_restart: bool,
    /// A card outlived the server's wait (VNC-UI-R4 M5): the question it asked. The answer starts a new attempt,
    /// which is answered by itself once if it asks exactly the same.
    stopped_waiting: Option<Question>,
    /// The question to answer by itself in the new attempt.
    auto_answer: Option<Question>,
    /// The question the shown card asks.
    asking: Option<Question>,
    user: gpui::Entity<TextInput>,
    password: gpui::Entity<SecureInput>,
    card_error: Option<String>,
    /// Focus the card's first stop at the next frame.
    focus_card: bool,
    /// The card buttons' focus handles, in order (Tab cycles them).
    stops: Vec<FocusHandle>,
    /// How many of `stops` the shown card uses.
    stop_count: Cell<usize>,
    details_open: bool,
    keyboard: Keyboard,
    mouse: Mouse,
    captured: bool,
    /// PROD opens view-only; turning it off is a confirmed step.
    view_only: bool,
    armed: Option<(Armed, Instant)>,
    menu: Option<Menu>,
    visible: bool,
    shown_once: bool,
    /// Waiting for the picture after the tab was shown again.
    refreshing: bool,
    remote: (u16, u16),
    tiles: Vec<Tile>,
    retired: Vec<Arc<RenderImage>>,
    generation: u64,
    bounds: Rc<Cell<Bounds<Pixels>>>,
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
}

impl EventEmitter<VncEvent> for VncView {}

impl Focusable for VncView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl VncView {
    pub fn new(entry: &Entry, window: &mut Window, cx: &mut Context<Self>) -> VncView {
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
        VncView {
            entry: entry.clone(),
            host,
            port,
            prod,
            focus,
            phase: Phase::Start,
            session: None,
            narrowed: Narrowed::default(),
            record: None,
            plain_ok: false,
            verified: None,
            larger_once: false,
            retry: None,
            pending_restart: false,
            stopped_waiting: None,
            auto_answer: None,
            asking: None,
            user,
            password,
            card_error: None,
            focus_card: true,
            stops: (0..8).map(|_| cx.focus_handle()).collect(),
            stop_count: Cell::new(0),
            details_open: false,
            keyboard: Keyboard::new(),
            mouse: Mouse::new(),
            captured: false,
            view_only: prod,
            armed: None,
            menu: None,
            visible: false,
            shown_once: false,
            refreshing: false,
            remote: (0, 0),
            tiles: Vec::new(),
            retired: Vec::new(),
            generation: 0,
            bounds: Rc::new(Cell::new(Bounds::default())),
            marked: None,
            notice: None,
            cut_text_noted: false,
            bell: None,
            wake: tx,
            drain: drain_tx,
            _wake_task: wake_task,
            _drain_task: drain_task,
            _subs: vec![intercept, blur],
            #[cfg(test)]
            sent_for_test: Vec::new(),
        }
    }

    pub fn title(&self) -> String {
        self.entry.name.clone()
    }

    pub fn environment(&self) -> Option<String> {
        self.entry.environment.clone()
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
        format!("{} (VNC)", self.address())
    }

    /// Whether a helper runs for this tab (every state that holds one: closing asks first).
    pub fn is_live(&self) -> bool {
        self.session.is_some() && !matches!(self.phase, Phase::Start | Phase::Ended { .. })
    }

    /// The session's environment changed in the editor. Becoming PROD on a live connection without TLS ends it
    /// with the policy card (VNC-UI-R4 M1); PROD also turns view-only on.
    pub fn set_environment(&mut self, environment: Option<String>, cx: &mut Context<Self>) {
        let prod = myxterm_sessions::is_prod_tag(environment.as_deref());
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
                let plain = self
                    .session
                    .as_ref()
                    .is_some_and(|s| s.sequence().unencrypted());
                if self.is_live() && plain {
                    self.end(policy::prod_unencrypted_card(), None);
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
                self.refreshing = true;
                s.with_framebuffer(|fb| fb.damage_all());
            }
            let _ = self.drain.unbounded_send(());
        }
        cx.notify();
    }

    fn end(&mut self, card: Card, detail: Option<String>) {
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        self.captured = false;
        self.marked = None;
        self.keyboard.release_all();
        self.mouse.release_all();
        self.menu = None;
        self.armed = None;
        self.refreshing = false;
        self.details_open = false;
        self.phase = Phase::Ended { card, detail };
        self.focus_card = true;
    }

    /// Dials (Connect, Reconnect, or the first show).
    fn connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(None, window, cx);
    }

    /// Starts an attempt: the request computed from the policy, or `retry` (Trust, Connect without TLS…).
    fn start(&mut self, retry: Option<Request>, window: &mut Window, cx: &mut Context<Self>) {
        self.card_error = None;
        self.notice = None;
        self.details_open = false;
        self.armed = None;
        self.verified = None;
        self.asking = None;
        // A restart after the server stopped waiting keeps the card's answer (and its tick) for the same question.
        self.auto_answer = self.stopped_waiting.take();
        if self.auto_answer.is_none() {
            self.plain_ok = false;
        }
        if let Some(s) = &mut self.session {
            s.disconnect();
        }
        self.session = None;
        if let Err(m) = crate::remote_desktop::target(&self.entry) {
            self.end(
                ended_card(
                    "Can't connect",
                    format!("{m}. Edit the session."),
                    &[Button::EditSession, Button::Close],
                ),
                None,
            );
            cx.notify();
            return;
        }
        let Some(engine) = myxterm_vnc::engine_path() else {
            self.end(
                ended_card(
                    "VNC engine missing",
                    format!(
                        "MyXterm's VNC engine ({}) isn't installed next to the app.",
                        myxterm_vnc::ENGINE_NAME
                    ),
                    &[Button::SystemClient, Button::Close],
                ),
                None,
            );
            cx.notify();
            return;
        };
        // Records and pins fail closed: a file that can't be read connects to nothing (VNC-UI-R4 M2).
        let record = match records_path() {
            None => None,
            Some(p) => match Records::open(&p).map_err(|e| e.to_string()).and_then(|r| {
                r.lookup(None, &self.host, self.port)
                    .map_err(|d| d.to_string())
            }) {
                Ok(w) => w,
                Err(e) => {
                    let file = p.display();
                    self.end(
                        ended_card(
                            "Not connected",
                            format!(
                                "MyXterm can't read which VNC hosts used TLS before ({file}): {e}. Without it \
                                 MyXterm can't tell whether {} may connect without TLS, so nothing was sent. \
                                 Repair the file, or remove it to start over.",
                                self.address()
                            ),
                            &[Button::Close],
                        ),
                        None,
                    );
                    cx.notify();
                    return;
                }
            },
        };
        let pin = match pins_path() {
            None => None,
            Some(p) => match crate::rdp_view::pin_in_scope(
                &p,
                myxterm_vnc::PIN_SCOPE,
                &self.host,
                self.port,
            ) {
                Ok(pin) => pin,
                Err(m) => {
                    self.end(ended_card("Not connected", m, &[Button::Close]), None);
                    cx.notify();
                    return;
                }
            },
        };
        let request = match retry {
            Some(r) => r,
            None => {
                let (allowed, narrowed) = policy::allowed_for(
                    self.prod,
                    false,
                    self.entry.desktop.require_tls,
                    record,
                    pin.is_some(),
                );
                self.narrowed = narrowed;
                let max_pixels = if std::mem::take(&mut self.larger_once) {
                    MAX_PIXELS
                } else {
                    DEFAULT_MAX_PIXELS
                };
                Request {
                    transport: Transport::Tcp,
                    host: self.host.clone(),
                    port: self.port,
                    tls_name: self.host.clone(),
                    allowed,
                    max_width: MAX_SIDE,
                    max_height: MAX_SIDE,
                    max_pixels,
                    pin,
                }
            }
        };
        self.record = record;
        self.retry = None;
        // Step 5 dials directly; tunnels come with step 6.
        let route = Route {
            prod: self.prod,
            tunnelled: false,
        };
        let sequence = Sequence::new(request.clone(), route);
        let wake = self.wake.clone();
        match myxterm_vnc::Client::spawn(
            &engine,
            request,
            Box::new(move || {
                let _ = wake.unbounded_send(());
            }),
        ) {
            Ok(cl) => {
                self.session = Some(Session::new(cl, sequence));
                self.phase = Phase::Connecting(Stage::Connecting);
                self.remote = (0, 0);
                self.focus_card = true;
                window.focus(&self.focus, cx);
            }
            Err(e) => self.end(
                ended_card(
                    "VNC engine error",
                    format!("Couldn't start the VNC engine: {e}"),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
            ),
        }
        cx.notify();
    }

    fn context(&self) -> policy::Context {
        let seq = self.session.as_ref().map(|s| s.sequence());
        policy::Context {
            prod: self.prod,
            narrowed: self.narrowed,
            offered: seq.and_then(|s| s.offered()),
            can_retry_without_tls: seq.is_some_and(|s| s.retry_without_tls().is_some()),
        }
    }

    fn question(&self) -> Option<Question> {
        let s = self.session.as_ref()?.sequence();
        Some(Question {
            chosen: s.chosen()?,
            auth: None,
            tls: self.verified.is_some(),
            sha256: self.verified,
        })
    }

    /// Everything the helper sent since the last wake-up.
    fn pump(&mut self, cx: &mut Context<Self>) {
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
                Update::Exited(why) => self.exited(why),
            }
        }
        self.flush();
        cx.notify();
    }

    fn exited(&mut self, why: Option<String>) {
        match &self.phase {
            // These cards stay: the helper ended under them, the answer starts a new attempt.
            Phase::Trust(_) | Phase::Changed { .. } | Phase::Ended { .. } => {
                if let Some(s) = &mut self.session {
                    s.disconnect();
                }
                self.session = None;
            }
            Phase::Unencrypted | Phase::Password(_) if self.stopped_waiting.is_some() => {
                self.session = None;
            }
            _ => self.end(
                ended_card(
                    "VNC engine stopped",
                    why.unwrap_or_else(|| "The VNC engine stopped.".into()),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
            ),
        }
    }

    fn event(&mut self, e: Event, cx: &mut Context<Self>) {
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
                self.retry = self
                    .session
                    .as_ref()
                    .and_then(|s| s.sequence().retry_trusting());
                self.phase = Phase::Trust(info);
                self.focus_card = true;
            }
            Event::CertChanged { pinned, presented } => {
                self.phase = Phase::Changed { pinned, presented };
                self.focus_card = true;
            }
            Event::NeedPassword { kind, .. } => {
                let q = self.question();
                if self.auto_answer.take().is_some_and(|a| Some(a) == q) {
                    self.asking = q;
                    self.phase = Phase::Password(kind);
                    self.submit_password(cx);
                    return;
                }
                self.asking = q;
                self.phase = Phase::Password(kind);
                self.focus_card = true;
            }
            Event::Connected {
                width, height, tls, ..
            } => self.connected(width, height, tls),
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
                        "The remote copied text; the VNC tab doesn't take the remote clipboard yet.".into(),
                        false,
                    ));
                }
            }
            Event::Refreshed { .. } => self.refreshing = false,
            Event::Closed { .. } => self.end(
                ended_card(
                    "Disconnected",
                    "The server closed the connection (the computer was shut down, the user logged out, or the \
                     VNC server stopped).",
                    &[Button::Reconnect, Button::Close],
                ),
                None,
            ),
            Event::Failed {
                kind,
                numbers,
                detail,
                ..
            } => self.failed(kind, &numbers, detail.as_str()),
        }
    }

    /// The security choice arrived: go on, ask first, or refuse.
    fn security(&mut self, cx: &mut Context<Self>) {
        let Some(s) = &self.session else { return };
        let seq = s.sequence();
        let unencrypted = seq.unencrypted();
        if unencrypted && self.prod {
            // PROD never connects without TLS on a direct route (the Sequence refuses `Go` as well).
            self.end(policy::prod_unencrypted_card(), None);
            return;
        }
        if policy::ask_before_unencrypted(false, unencrypted, self.record) {
            let q = self.question();
            if self.auto_answer.take().is_some_and(|a| Some(a) == q) {
                self.asking = q;
                self.go(cx);
                return;
            }
            self.asking = q;
            self.phase = Phase::Unencrypted;
            self.focus_card = true;
            return;
        }
        self.go(cx);
    }

    fn go(&mut self, _: &mut Context<Self>) {
        let Some(s) = &mut self.session else { return };
        match s.go() {
            Ok(()) => {
                self.phase = Phase::Connecting(Stage::Negotiating);
                let _ = self.drain.unbounded_send(());
            }
            Err(_) => self.end(policy::prod_unencrypted_card(), None),
        }
    }

    fn connected(&mut self, width: u16, height: u16, tls: bool) {
        self.phase = Phase::Connected;
        self.remote = (width, height);
        self.asking = None;
        self.stopped_waiting = None;
        self.auto_answer = None;
        self.refreshing = false;
        if self.prod {
            self.view_only = true;
        }
        let verified = tls && self.verified.is_some();
        if let Some(word) = policy::record_to_write(self.prod, self.record, verified, self.plain_ok)
            && let Some(p) = records_path()
        {
            let saved =
                Records::open(&p).and_then(|mut r| r.record(None, &self.host, self.port, word));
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

    fn failed(&mut self, kind: FailKind, numbers: &[u32; 10], detail: &str) {
        // A card waiting for the user outlives the server's wait (VNC-UI-R4 M5).
        if matches!(self.phase, Phase::Unencrypted | Phase::Password(_))
            && policy::server_stopped_waiting(kind)
        {
            self.stopped_waiting = self.asking;
            return;
        }
        // The trust card stays: its answer is a new attempt.
        if matches!(self.phase, Phase::Trust(_) | Phase::Changed { .. }) {
            return;
        }
        let ctx = self.context();
        if kind == FailKind::VeNCryptNoX509 {
            self.retry = self
                .session
                .as_ref()
                .and_then(|s| s.sequence().retry_without_tls());
        }
        let card = policy::card_for(kind, numbers, &ctx);
        let detail = (!detail.is_empty()).then(|| detail.to_string());
        self.end(card, detail);
    }

    fn submit_unencrypted(&mut self, cx: &mut Context<Self>) {
        if self.stopped_waiting.is_some() || self.session.is_none() {
            self.restart_after_wait(cx);
            return;
        }
        self.go(cx);
        cx.notify();
    }

    /// The server stopped waiting while the card was up: the answer starts a new attempt, which answers the same
    /// question by itself once.
    fn restart_after_wait(&mut self, cx: &mut Context<Self>) {
        self.pending_restart = true;
        cx.notify();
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
        if self.password.read(cx).is_empty() {
            self.card_error = Some("Type the password.".into());
            cx.notify();
            return;
        }
        if self.stopped_waiting.is_some() || self.session.is_none() {
            // The field keeps the password for the new attempt's same question.
            self.restart_after_wait(cx);
            return;
        }
        let user = if kind == CredentialKind::UserPassword {
            let u = self.user.read(cx).text();
            if u.trim().is_empty() {
                self.card_error = Some("Type the user name.".into());
                cx.notify();
                return;
            }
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
        let Some(secret) = Secret::new(secret) else {
            self.card_error = Some("The password is too long.".into());
            cx.notify();
            return;
        };
        let Some(s) = &mut self.session else { return };
        match s.credentials(user, secret) {
            Ok(()) => {
                self.card_error = None;
                self.phase = Phase::Connecting(Stage::Authenticating);
                let _ = self.drain.unbounded_send(());
            }
            Err(v) => self.end(
                ended_card(
                    "VNC engine error",
                    format!("The password could not be sent ({}).", v.0),
                    &[Button::Reconnect, Button::Close],
                ),
                None,
            ),
        }
        cx.notify();
    }

    /// "Trust for this host and port": pin it (first use only) and connect again with exactly that certificate.
    fn trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Phase::Trust(info) = &self.phase else {
            return;
        };
        let sha = info.sha256;
        let saved = pins_path()
            .ok_or_else(|| "no data folder".to_string())
            .and_then(|p| {
                myxterm_tlstrust::pins::PinStore::open(&p)
                    .and_then(|mut s| {
                        s.insert_new(myxterm_vnc::PIN_SCOPE, &self.host, self.port, CertPin(sha))
                    })
                    .map_err(|e| e.to_string())
            });
        match saved {
            Ok(true) => match self.retry.take() {
                Some(r) => {
                    // The pin narrows the next attempts to TLS (the record follows once it connects).
                    self.narrowed.pinned = true;
                    self.start(Some(r), window, cx);
                }
                None => self.end(
                    ended_card(
                        "Certificate trusted",
                        "The certificate is trusted for this host and port. Reconnect to use it.",
                        &[Button::Reconnect, Button::Close],
                    ),
                    None,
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
            ),
            Err(e) => self.end(
                ended_card(
                    "Not connected",
                    format!("Couldn't save the trusted certificate: {e}"),
                    &[Button::Close],
                ),
                None,
            ),
        }
        cx.notify();
    }

    /// The user ended the session (strip, a card's Disconnect, Escape while connecting).
    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.stopped_waiting = None;
        self.auto_answer = None;
        self.end(
            ended_card(
                "Disconnected",
                "You ended the session.",
                &[Button::Reconnect, Button::Close],
            ),
            None,
        );
        cx.notify();
    }

    fn press(&mut self, b: Button, window: &mut Window, cx: &mut Context<Self>) {
        match b {
            Button::Disconnect => self.disconnect(cx),
            Button::Close => cx.emit(VncEvent::Close),
            Button::Reconnect => self.connect(window, cx),
            Button::ReconnectLarger => {
                self.larger_once = true;
                self.connect(window, cx);
            }
            Button::EditSession => cx.emit(VncEvent::EditSession(self.entry.id.clone())),
            Button::SystemClient => {
                cx.emit(VncEvent::OpenInSystemClient(Box::new(self.entry.clone())))
            }
            Button::ConnectWithoutTls => match self.retry.take() {
                Some(r) => self.start(Some(r), window, cx),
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

    fn start_pressed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prod && !self.confirm(Armed::Connect, cx) {
            return;
        }
        self.connect(window, cx);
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

    /// Whether input goes to the remote: connected, not view-only.
    fn input_on(&self) -> bool {
        matches!(self.phase, Phase::Connected) && !self.view_only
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
        self.send(&out);
        cx.stop_propagation();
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
            Phase::Connecting(_) if key == "escape" => {
                self.disconnect(cx);
                cx.stop_propagation();
            }
            _ if key == "escape" && self.menu.is_some() => {
                self.menu = None;
                cx.notify();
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

    /// The card's Tab stops in visual order: the password card's fields or the first-unencrypted card's tick, then
    /// the buttons.
    fn card_stops(&self, cx: &App) -> Vec<FocusHandle> {
        let mut out = Vec::new();
        match self.phase {
            Phase::Password(kind) => {
                if kind == CredentialKind::UserPassword {
                    out.push(self.user.read(cx).focus_handle(cx));
                }
                out.push(self.password.read(cx).focus_handle(cx));
            }
            Phase::Unencrypted => out.push(self.stops[TICK].clone()),
            _ => {}
        }
        out.extend(self.stops[..self.stop_count.get()].iter().cloned());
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

    /// The card's default: the first field of the password card, else its first button (never the tick).
    fn focus_first_stop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let first = match self.phase {
            Phase::Password(_) => self.card_stops(cx).first().cloned(),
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
        let generation = &mut self.generation;
        s.with_framebuffer(|fb| tiles::upload(fb, tiles, retired, generation));
    }

    /// Tests: the desktop as if connected at `w` x `h` (no helper: [`Self::send`] only records).
    #[cfg(test)]
    pub(crate) fn connected_for_test(&mut self, w: u16, h: u16) {
        self.phase = Phase::Connected;
        self.remote = (w, h);
    }

    #[cfg(test)]
    pub(crate) fn ended_for_test(&mut self, card: Card) {
        self.end(card, Some("text from the server".into()));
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

/// A card button's label and look. Disconnect on a downgrade stop is the only, and so the primary, way on.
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
        Button::ConnectWithoutTls => ("Connect without TLS\u{2026}", ButtonKind::Ghost),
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
                    b.child(chrome::note("Text from the server:", color::TEXT_TERTIARY))
                        .child(
                            chrome::note(d.to_string(), color::TEXT_TERTIARY)
                                .font_family(theme::MONO_FONT),
                        )
                });
        }
        let buttons = card
            .buttons
            .iter()
            .enumerate()
            .map(|(i, &b)| {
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
                format!("{} {}", self.address(), stage_text(s)),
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

    fn unencrypted_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let seq = self.session.as_ref().map(|s| s.sequence());
        let minor = seq.map_or(0, |s| s.minor());
        let what = match seq.and_then(|s| s.chosen()) {
            Some(security::NONE) => "no password and no encryption",
            Some(security::VNC_AUTH) => "a VNC password, without encryption",
            _ => "no encryption",
        };
        let buttons = vec![
            self.card_button(
                0,
                "Disconnect",
                ButtonKind::Secondary,
                |this, _, cx| this.disconnect(cx),
                cx,
            ),
            self.card_button(
                1,
                "Connect without encryption",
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
                    "{} offers {what} (RFB 3.{minor}). Everything you type and see, including the password, \
                     crosses the network readable by anyone on the way. Nothing was sent yet.",
                    self.address()
                ),
                color::ERROR,
            ))
            .child(checkbox(
                "vnc-plain-ok",
                &tick_focus,
                self.plain_ok,
                "Don't ask again for this host and port".into(),
                |this, _| this.plain_ok = !this.plain_ok,
                cx,
            ))
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, "Not encrypted".into(), body)
    }

    fn password_card(&self, kind: CredentialKind, cx: &mut Context<Self>) -> gpui::Div {
        let seq = self.session.as_ref().map(|s| s.sequence());
        let vnc_password = seq.and_then(|s| s.chosen()) == Some(security::VNC_AUTH);
        let plain = seq.is_some_and(|s| s.unencrypted());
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
                "Disconnect",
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
            .when(vnc_password, |d| {
                d.child(chrome::note(
                    "VNC passwords: only the first 8 characters count.",
                    color::TEXT_TERTIARY,
                ))
            })
            .when(plain, |d| {
                d.child(chrome::note(
                    "Not encrypted: the sign-in crosses the network without TLS.",
                    color::ERROR,
                ))
            })
            .when_some(self.card_error.clone(), |d, e| {
                d.child(chrome::note(e, color::ERROR))
            })
            .children(self.waiting_line())
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, format!("Sign in to {}", self.address()), body)
    }

    fn trust_card(&self, info: &CertInfo, cx: &mut Context<Self>) -> gpui::Div {
        // No default button: Enter does nothing here.
        let buttons = vec![
            self.card_button(
                0,
                "Trust for this host and port",
                ButtonKind::Secondary,
                |this, window, cx| this.trust(window, cx),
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
                "If you trust it, your password will be sent to this computer. Compare the fingerprint with the \
                 one its administrator sees.",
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
            .child(chrome::note(
                "If the server's certificate was really replaced: session menu > Forget TLS record\u{2026}",
                color::TEXT_SECONDARY,
            ))
            .child(self.buttons_row(buttons));
        chrome::card_frame(self.prod, "Certificate changed".into(), body)
    }

    fn strip(&self, focused: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let spec = crate::terminal_view::strip_spec_remote(self.entry.environment.as_deref());
        let level = strip_level(f32::from(self.bounds.get().size.width));
        let connected = matches!(self.phase, Phase::Connected);
        let plain = self
            .session
            .as_ref()
            .is_some_and(|s| s.sequence().unencrypted());
        let (sec_text, sec_col, sec_warn) = match (&self.phase, plain) {
            (Phase::Connected, true) => ("Not encrypted", color::ERROR, true),
            (Phase::Connected, false) if self.narrowed.pinned => {
                ("TLS \u{00b7} trusted certificate", color::OK, false)
            }
            (Phase::Connected, false) => ("TLS", color::OK, false),
            _ if self.narrowed.any() => ("TLS required", color::TEXT_TERTIARY, false),
            _ => ("TLS preferred", color::TEXT_TERTIARY, false),
        };
        let hint = if !connected {
            match &self.phase {
                Phase::Connecting(s) => Some(stage_text(*s).to_string()),
                _ => None,
            }
        } else if self.refreshing {
            Some("Refreshing\u{2026}".into())
        } else if self.view_only {
            Some("view only".into())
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
        let mut row = div()
            .h(px(size::IDENTITY_STRIP))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .bg(c(if focused { color::RAISED } else { color::APP }))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .when_some(spec.0.clone(), |d, env| {
                d.child(crate::workspace::env_plate(&env, true))
            })
            .child(
                div()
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
                        .text_size(px(12.0))
                        .text_color(c(color::TEXT_TERTIARY))
                        .child("VNC \u{00b7} built-in"),
                )
            })
            .child(crate::workspace::plate(sec_text.into(), sec_col, sec_warn))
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
                row = row.child(
                    strip_button("vnc-more", "\u{22ef}")
                        .aria_label("More")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.menu = if this.menu == Some(Menu::More) {
                                None
                            } else {
                                Some(Menu::More)
                            };
                            cx.notify();
                        })),
                );
            } else {
                if self.prod {
                    row = row.child(
                        strip_button(
                            "vnc-view-only",
                            if !self.view_only {
                                "View only"
                            } else if self.is_armed(Armed::Control) {
                                "Press again to control"
                            } else {
                                "Control"
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_view_only(cx))),
                    );
                }
                row = row
                    .child(
                        strip_button("vnc-keys", "Send keys \u{25be}")
                            .when(!keys_on, |d| d.opacity(0.5))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.input_on() {
                                    this.menu = if this.menu == Some(Menu::Keys) {
                                        None
                                    } else {
                                        Some(Menu::Keys)
                                    };
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        strip_button("vnc-refresh", "Refresh")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        strip_button("vnc-disconnect", "Disconnect")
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

    fn menu(&self, which: Menu, cx: &mut Context<Self>) -> gpui::Div {
        let item = |id: &'static str, label: String| {
            div()
                .id(id)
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
            "Press again to send Ctrl+Alt+Del to PROD".to_string()
        } else {
            "Ctrl+Alt+Del".to_string()
        };
        let mut d = div()
            .absolute()
            .top(px(size::IDENTITY_STRIP))
            .right(px(8.0))
            .p_1()
            .flex()
            .flex_col()
            .rounded(px(size::R_MD))
            .bg(c(color::RAISED))
            .border_1()
            .border_color(c(color::BORDER))
            .shadow(theme::elevation(2))
            .child(
                item("vnc-menu-cad", cad)
                    .when(!self.input_on(), |d| d.opacity(0.5))
                    .on_click(cx.listener(|this, _, _, cx| this.ctrl_alt_del(cx))),
            );
        if which == Menu::More {
            if self.prod {
                let label = if !self.view_only {
                    "View only".to_string()
                } else if self.is_armed(Armed::Control) {
                    "Press again to control".to_string()
                } else {
                    "Control".to_string()
                };
                d = d.child(
                    item("vnc-menu-view-only", label)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_view_only(cx))),
                );
            }
            d = d
                .child(
                    item("vnc-menu-refresh", "Refresh".into())
                        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                )
                .child(
                    item("vnc-menu-disconnect", "Disconnect".into())
                        .on_click(cx.listener(|this, _, _, cx| this.disconnect(cx))),
                );
        }
        d
    }
}

impl Render for VncView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for img in self.retired.drain(..) {
            let _ = window.drop_image(img);
        }
        if std::mem::take(&mut self.pending_restart) {
            self.connect(window, cx);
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
        let input_entity = cx.entity();
        let input_focus = self.focus.clone();
        let surface = canvas(
            move |bounds, _, _| {
                bounds_cell.set(bounds);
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
        if overlay.is_some() && std::mem::take(&mut self.focus_card) && self.visible {
            self.focus_first_stop(window, cx);
        }
        let menu = self.menu.filter(|_| connected).map(|m| self.menu(m, cx));
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(self.strip(focused, cx))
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
                    .aria_label(format!("VNC desktop of {}", self.address()))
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
    use gpui::{Entity, TestAppContext, VisualTestContext};

    #[test]
    fn the_strip_folds_by_width() {
        assert_eq!(strip_level(1280.0), StripLevel::Full);
        assert_eq!(strip_level(820.0), StripLevel::Full);
        assert_eq!(strip_level(700.0), StripLevel::Compact);
        assert_eq!(strip_level(559.0), StripLevel::Overflow);
        assert_eq!(strip_level(0.0), StripLevel::Overflow);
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

    fn view(cx: &mut TestAppContext, prod: bool) -> (Entity<VncView>, &mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings());
            cx.bind_keys(crate::text_input::key_bindings());
        });
        let entry = Entry {
            id: "s-vnc".into(),
            name: "vnc lab".into(),
            kind: myxterm_sessions::Kind::Vnc,
            host: "192.0.2.20".into(),
            environment: prod.then(|| "prod".into()),
            ..Default::default()
        };
        let (host, cx) = cx.add_window_view(|window, cx| Host {
            vnc: cx.new(|cx| VncView::new(&entry, window, cx)),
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

    fn connected(cx: &mut TestAppContext, prod: bool) -> (Entity<VncView>, &mut VisualTestContext) {
        let (vnc, cx) = view(cx, prod);
        cx.update(|window, cx| {
            vnc.update(cx, |v, cx| {
                v.connected_for_test(1280, 720);
                v.set_visible(true, window, cx);
            })
        });
        cx.run_until_parked();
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

    #[gpui::test]
    fn the_first_click_captures_and_is_delivered_and_hover_is_not(cx: &mut TestAppContext) {
        let (vnc, cx) = connected(cx, false);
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
    }

    #[gpui::test]
    fn prod_opens_view_only_and_control_takes_two_presses(cx: &mut TestAppContext) {
        let (vnc, cx) = connected(cx, true);
        click(&vnc, cx);
        assert!(
            !cx.update(|_, cx| vnc.read(cx).captured),
            "view-only: a click does not capture"
        );
        assert!(
            sent(&vnc, cx).is_empty(),
            "nothing reaches a view-only PROD desktop"
        );
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.toggle_view_only(cx)));
        assert!(
            cx.update(|_, cx| vnc.read(cx).view_only),
            "one press only arms"
        );
        cx.update(|_, cx| vnc.update(cx, |v, cx| v.toggle_view_only(cx)));
        assert!(!cx.update(|_, cx| vnc.read(cx).view_only));
        click(&vnc, cx);
        assert!(cx.update(|_, cx| vnc.read(cx).captured));
    }

    #[gpui::test]
    fn a_prod_tab_waits_for_two_presses_before_dialling(cx: &mut TestAppContext) {
        let (vnc, cx) = view(cx, true);
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.set_visible(true, window, cx)));
        cx.run_until_parked();
        assert!(
            matches!(cx.update(|_, cx| vnc.read(cx).phase.clone()), Phase::Start),
            "PROD never dials on show"
        );
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.start_pressed(window, cx)));
        assert!(
            matches!(cx.update(|_, cx| vnc.read(cx).phase.clone()), Phase::Start),
            "one press arms"
        );
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.start_pressed(window, cx)));
        assert!(!matches!(
            cx.update(|_, cx| vnc.read(cx).phase.clone()),
            Phase::Start
        ));
    }

    #[gpui::test]
    fn a_card_focuses_its_first_button_and_tab_stays_on_it(cx: &mut TestAppContext) {
        let (vnc, cx) = connected(cx, false);
        cx.update(|_, cx| {
            vnc.update(cx, |v, cx| {
                v.ended_for_test(ended_card(
                    "Disconnected",
                    "x",
                    &[Button::Reconnect, Button::Close],
                ));
                cx.notify();
            })
        });
        cx.run_until_parked();
        let stops = cx.update(|_, cx| vnc.read(cx).stops[..2].to_vec());
        assert!(
            cx.update(|window, _| stops[0].is_focused(window)),
            "Reconnect is the default"
        );
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(cx.update(|window, _| stops[1].is_focused(window)));
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(false, window, cx)));
        assert!(
            cx.update(|window, _| stops[0].is_focused(window)),
            "Tab wraps on the card"
        );
        cx.update(|window, cx| vnc.update(cx, |v, cx| v.tab_card(true, window, cx)));
        assert!(cx.update(|window, _| stops[1].is_focused(window)));
    }

    #[gpui::test]
    fn the_release_chord_and_hiding_release_the_keyboard(cx: &mut TestAppContext) {
        let (vnc, cx) = connected(cx, false);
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
}
