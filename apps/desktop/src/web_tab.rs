//! A web session in a MyXterm tab (PROTO-008, issue #301; binding review FABLE_WEB_TAB_301, W1–W16; code review
//! FABLE_WEB_TAB_CODE_404, M1–M11).
//!
//! The tab is GPUI: the identity strip (the engine's committed origin, the class plate, the HTTP mark, back/forward/
//! reload, Copy address, Copy user), notes, and every card the page can cause (another host, leaving HTTPS, a
//! JavaScript dialog, HTTP sign-in, a load error). HTTPS is encrypted, but its server certificate isn't checked.
//! The page itself is the system engine (`myxterm_webview`), shown through `gpui::NativeView`.
//!
//! - A tab starts **cold** ("Load page"); restore, startup, presets and bulk open never load it (W13). A PROD session
//!   over HTTP takes two presses of Load page, as it takes two presses of Open.
//! - What the strip shows comes from the engine's [`PageState`], read on every wake-up (M4): never from an event that
//!   could be dropped.
//! - Nothing here moves the keyboard on a page event: no load, card or note focuses anything (W3). F6 (or ⌘L / Ctrl+L)
//!   moves from the page to the front card, or to the strip, and back (M6); Tab cycles inside the card or the strip,
//!   Esc is Cancel / Stay, Enter acts only on the focused button.
//! - Where there is no engine (Linux Wayland) the tab says so, with Copy address, and starts no program
//!   (W12).
//! - At most `myxterm_webview::MAX_LIVE` pages are loaded; the workspace unloads the oldest hidden one (W14).

use crate::remote_view::capture::plain_tab;
use crate::remote_view::chrome::{self, strip_button};
use crate::secure_input::SecureInput;
use crate::text_input::TextInput;
use crate::theme::{self, c, color, size};
use crate::workspace::{ButtonKind, Workspace, keeps_prod};
use futures::StreamExt as _;
use gpui::{
    App, ClipboardItem, Context, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    NativeView, Render, Task, Window, div, prelude::*, px,
};
use myxterm_l10n::tr;
use myxterm_sessions::Entry;
use myxterm_sessions::web::{WebUrl, parse_url};
use myxterm_webview::policy::clean_text;
use myxterm_webview::{
    Denied, DialogAnswer, DialogKind, Event, LoadError, Origin, PageState, Stop, WebView,
};
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;
use zeroize::Zeroizing;

/// Cards waiting at once; more are answered "cancel" at once (CLAUDE.md §4: bounded).
const MAX_CARDS: usize = 8;
/// Notes kept under the strip.
const MAX_NOTES: usize = 4;
/// The identity's longest form in the strip, in characters; a longer host keeps its end (the registrable part).
const IDENTITY_CHARS: usize = 64;
/// A remembered HTTP-auth password is wiped if its page doesn't finish the sign-in within two minutes.
const WEB_AUTH_REMEMBER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// The app chords that reach MyXterm before the page sees them (W2): the command palette, new and close tab, moving
/// between tabs, and the way from the page to the tab's own controls (M6). Nothing else: every other key, Esc
/// included, is the page's.
/// The App Store edition has no local terminal: there the new-tab chord is Connect's, and is reserved the same.
macro_rules! reserved {
    ($($a:ident),* ; $new_tab_in_store:ident) => {
        #[cfg_attr(not(test), allow(dead_code))]
        pub(crate) const RESERVED: &[&str] = &[$(stringify!($a)),*];
        #[cfg(test)]
        const NEW_TAB_IN_STORE: &str = stringify!($new_tab_in_store);
        fn reserve(view: &NativeView) {
            $(view.reserve_action::<crate::$a>();)*
            if crate::edition::STORE {
                view.reserve_action::<crate::$new_tab_in_store>();
            }
        }
    };
}
reserved!(
    OpenPalette,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    SelectTab1,
    SelectTab2,
    SelectTab3,
    SelectTab4,
    SelectTab5,
    SelectTab6,
    SelectTab7,
    SelectTab8,
    SelectTab9,
    FocusWebControls;
    QuickConnect
);

/// What the tab tells the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WebTabEvent {
    /// The page went live (the workspace counts it against the cap).
    Live,
    /// "Copy user" of this session (the workspace reads its credential).
    CopyUser(String),
    Toast(String),
    EditSession(String),
    /// The session has a question of its team folder open (TEAM-001): it comes before the page.
    TeamAsks(String),
}

/// Something that waits in the page area.
#[derive(Debug, Clone)]
pub(crate) enum Card {
    OtherHost {
        url: String,
        host: String,
    },
    Downgrade {
        url: String,
        host: String,
    },
    Dialog {
        id: u64,
        kind: DialogKind,
        text: String,
        /// The frame that asked (S7).
        origin: String,
    },
    Auth {
        id: u64,
        host: String,
        port: u16,
        realm: String,
        https: bool,
        retry: bool,
        rememberable: bool,
        remember: bool,
    },
    SaveWebForm {
        origin: String,
        username: String,
        password: WebFormPassword,
        allow_http: bool,
    },
    Error {
        text: String,
    },
    Crashed,
    Repost,
}

/// A line under the strip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Note {
    /// A pop-up the user's click asked for: Open in this tab · Copy link.
    Popup {
        url: String,
    },
    Text(String),
}

/// Shared across card renders so the zeroizing password isn't copied on every frame. Debug never prints its value.
#[derive(Clone)]
pub(crate) struct WebFormPassword(Rc<Zeroizing<String>>);

impl std::fmt::Debug for WebFormPassword {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// A place the keyboard can be on a card, in Tab order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardStop {
    Prompt,
    User,
    Password,
    Remember,
    Cancel,
    Extra,
    Mute,
    Ok,
}

/// The card's stops in Tab order.
fn card_stops(card: &Card, mute: bool) -> Vec<CardStop> {
    use CardStop::*;
    match card {
        Card::OtherHost { .. } => vec![Cancel, Extra, Ok],
        Card::Downgrade { .. } | Card::Error { .. } | Card::Crashed | Card::Repost => {
            vec![Cancel, Ok]
        }
        Card::Dialog { kind, .. } => {
            let mut v = Vec::new();
            if matches!(kind, DialogKind::Prompt { .. }) {
                v.push(Prompt);
            }
            if !matches!(kind, DialogKind::Alert) {
                v.push(Cancel);
            }
            if mute {
                v.push(Mute);
            }
            v.push(Ok);
            v
        }
        Card::Auth { rememberable, .. } => {
            if *rememberable {
                vec![User, Password, Remember, Cancel, Ok]
            } else {
                vec![User, Password, Cancel, Ok]
            }
        }
        Card::SaveWebForm { origin, .. } => {
            if origin.starts_with("http://") {
                vec![Remember, Cancel, Ok]
            } else {
                vec![Cancel, Ok]
            }
        }
    }
}

impl Card {
    /// Where the keyboard lands when it comes to this card.
    fn entry_stop(&self, mute: bool) -> CardStop {
        card_stops(self, mute)[0]
    }
}

/// A place the keyboard can be on the strip or the notes, in Tab order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StripStop {
    Back,
    Forward,
    Reload,
    CopyAddress,
    CopyUser,
    FillLogin,
    /// A note's button: (note, 0 = Open in this tab, 1 = Copy link, 2 = Dismiss).
    Note(usize, usize),
}

struct Live {
    web: WebView,
    view: NativeView,
    _events: Option<Task<()>>,
}

pub(crate) enum Page {
    /// Not loaded: "Load page".
    Cold,
    Live(Box<LiveSlot>),
    /// No engine here (W12): the reason in words.
    Unsupported(String),
}

/// Boxed so a cold tab stays small.
pub(crate) struct LiveSlot(Live);

/// A web password stays in zeroizing memory until the page finishes the sign-in navigation. It is never written for a
/// refused password or a cancelled load.
struct PendingAuthRemember {
    id: u64,
    host: String,
    port: u16,
    username: String,
    password: myxterm_vault::Secret,
    commits: u64,
}

/// The focus handles of the tab's own controls (M6).
struct Handles {
    cancel: FocusHandle,
    extra: FocusHandle,
    mute: FocusHandle,
    remember: FocusHandle,
    ok: FocusHandle,
    back: FocusHandle,
    forward: FocusHandle,
    reload: FocusHandle,
    copy_address: FocusHandle,
    copy_user: FocusHandle,
    fill_login: FocusHandle,
    notes: Vec<[FocusHandle; 3]>,
}

impl Handles {
    fn new(cx: &mut App) -> Handles {
        let h = || cx.focus_handle().tab_stop(true);
        Handles {
            cancel: h(),
            extra: h(),
            mute: h(),
            remember: h(),
            ok: h(),
            back: h(),
            forward: h(),
            reload: h(),
            copy_address: h(),
            copy_user: h(),
            fill_login: h(),
            notes: (0..MAX_NOTES).map(|_| [h(), h(), h()]).collect(),
        }
    }
}

pub(crate) struct WebTab {
    pub(crate) entry_id: String,
    /// A question of the team folder comes before the page (TEAM-001).
    team_asks: bool,
    name: String,
    env: Option<String>,
    prod: bool,
    url: Result<WebUrl, String>,
    /// The edited session, which leads to another page than the loaded one: the next page is its.
    edited: Option<Box<Entry>>,
    pub(crate) page: Page,
    focus: FocusHandle,
    handles: Handles,
    cards: VecDeque<Card>,
    pending_auth_remember: Vec<PendingAuthRemember>,
    notes: Vec<Note>,
    /// What the engine last said the page is (M4).
    state: PageState,
    /// The page's title as shown (cleaned).
    title: String,
    /// JavaScript dialogs since the page was committed: from the second on, a card offers "Stop dialogs" (S8).
    dialogs_seen: u32,
    /// The keyboard came to the tab's controls from the page (F6): it goes back there when the last card closes.
    from_page: bool,
    armed: Option<Instant>,
    supported: bool,
    user: Option<String>,
    auth_user: gpui::Entity<TextInput>,
    auth_pass: gpui::Entity<SecureInput>,
    prompt: gpui::Entity<TextInput>,
    /// The page's background as last set (the theme's surface; S13).
    background: Option<gpui::Hsla>,
    /// Counts pages made live: an answer that comes back after its page was unloaded (a file picker still open)
    /// reaches nothing (S2).
    generation: u64,
    /// X11 web pages are separate GTK toplevels. Hide the native surface while GPUI draws an overlay above it.
    #[cfg(target_os = "linux")]
    native_view_suppressed: bool,
    #[cfg(test)]
    pub(crate) log: Option<std::rc::Rc<std::cell::RefCell<myxterm_webview::FakeLog>>>,
}

impl EventEmitter<WebTabEvent> for WebTab {}

impl Focusable for WebTab {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.page {
            Page::Live(l) if self.cards.is_empty() => l.0.view.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }
}

/// The class of `e` as the strip's plate shows it, if any.
fn env_of(e: &Entry) -> Option<String> {
    e.environment
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// `label` in at most `max` characters: a longer one keeps its end, where a host's registrable part is (S12).
pub(crate) fn fit_identity(label: &str, max: usize) -> String {
    let n = label.chars().count();
    if n <= max {
        return label.to_string();
    }
    let tail: String = label.chars().skip(n - (max - 1)).collect();
    format!("…{tail}")
}

impl WebTab {
    /// A cold tab of `e` (nothing loads; W13). `supported`: whether this build has an engine.
    pub(crate) fn new(e: &Entry, supported: bool, cx: &mut Context<Self>) -> WebTab {
        let url = parse_url(&e.web.url).map_err(|why| crate::web_session::url_error_text(&why));
        WebTab {
            entry_id: e.id.clone(),
            team_asks: crate::connect::team_settled(e).is_err(),
            name: clean_text(&e.name, 80),
            env: env_of(e),
            prod: e.is_prod(),
            url,
            edited: None,
            page: if supported {
                Page::Cold
            } else {
                Page::Unsupported(unsupported_text())
            },
            focus: cx.focus_handle(),
            handles: Handles::new(cx),
            cards: VecDeque::new(),
            pending_auth_remember: Vec::new(),
            notes: Vec::new(),
            state: PageState::default(),
            title: String::new(),
            dialogs_seen: 0,
            from_page: false,
            armed: None,
            supported,
            user: e
                .user
                .clone()
                .filter(|u| crate::web_session::valid_web_user(u)),
            auth_user: cx.new(|cx| TextInput::new(tr!("User name"), "", cx).first_line_paste()),
            auth_pass: cx.new(|cx| SecureInput::new(tr!("Password"), cx)),
            prompt: cx.new(|cx| TextInput::new("", "", cx).first_line_paste()),
            background: None,
            generation: 0,
            #[cfg(target_os = "linux")]
            native_view_suppressed: false,
            #[cfg(test)]
            log: None,
        }
    }

    /// The session was edited: name, class and user follow; the address too while no page is loaded (a loaded page
    /// keeps the origin it was opened for until it is loaded again). A loaded PROD page stays PROD when the session leads
    /// to another one ([`keeps_prod`]).
    pub(crate) fn rebind(&mut self, e: &Entry, cx: &mut Context<Self>) {
        self.name = clean_text(&e.name, 80);
        if !keeps_prod(self.prod, || self.leads_there(e)) {
            self.env = env_of(e);
            self.prod = e.is_prod();
        }
        self.edited = (!self.leads_there(e)).then(|| Box::new(e.clone()));
        self.user = e
            .user
            .clone()
            .filter(|u| crate::web_session::valid_web_user(u));
        if !self.is_live() {
            self.url =
                parse_url(&e.web.url).map_err(|why| crate::web_session::url_error_text(&why));
            self.armed = None;
            self.team_asks = crate::connect::team_settled(e).is_err();
        }
        cx.notify();
    }

    /// Keep the X11 GTK toplevel from covering GPUI menus and sheets. The page and its state remain alive.
    #[cfg(target_os = "linux")]
    pub(crate) fn suppress_native_view(&mut self, suppress: bool, cx: &mut Context<Self>) {
        if self.native_view_suppressed != suppress {
            self.native_view_suppressed = suppress;
            cx.notify();
        }
    }

    /// Whether session `e` leads to the page this tab was opened for. With no page loaded it does: the next one is the
    /// session's.
    pub(crate) fn leads_there(&self, e: &Entry) -> bool {
        e.kind == myxterm_sessions::Kind::Web
            && (!self.is_live()
                || (parse_url(&e.web.url).ok()).is_some_and(|now| self.url.as_ref() == Ok(&now)))
    }

    /// The person has answered: the page may load.
    pub(crate) fn team_answered(&mut self) {
        self.team_asks = false;
    }

    /// The tab's label: the session's name (W6: never the page's title).
    pub(crate) fn title(&self) -> String {
        self.name.clone()
    }

    pub(crate) fn environment(&self) -> Option<String> {
        self.env.clone()
    }

    pub(crate) fn is_prod(&self) -> bool {
        self.prod
    }

    pub(crate) fn is_live(&self) -> bool {
        matches!(self.page, Page::Live(_))
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn cards(&self) -> &VecDeque<Card> {
        &self.cards
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn notes(&self) -> &[Note] {
        &self.notes
    }

    /// The engine's committed origin.
    fn committed(&self) -> Option<Origin> {
        self.state.committed.as_deref().and_then(Origin::of)
    }

    /// The host as a close confirmation names it.
    pub(crate) fn host_label(&self) -> String {
        match (self.committed(), &self.url) {
            (Some(o), _) => o.label(),
            (None, Ok(u)) => Origin::of(&u.url).map(|o| o.label()).unwrap_or_default(),
            (None, Err(_)) => String::new(),
        }
    }

    fn https(&self) -> bool {
        match (self.committed(), &self.url) {
            (Some(o), _) => o.https,
            (None, Ok(u)) => u.https,
            (None, Err(_)) => false,
        }
    }

    fn prod_http(&self) -> bool {
        self.prod && self.url.as_ref().is_ok_and(|u| !u.https)
    }

    fn home(&self) -> Option<Origin> {
        self.url.as_ref().ok().and_then(|u| Origin::of(&u.url))
    }

    fn off_host(&self) -> bool {
        match (self.committed(), self.home()) {
            (Some(c), Some(h)) => c.host != h.host,
            _ => false,
        }
    }

    // ---------------------------------------------------------------------------------------------- loading

    /// "Load page" pressed. A PROD session over HTTP arms on the first press and loads on the second within
    /// `web_session::ARM_FOR` (W13).
    pub(crate) fn press_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prod_http() {
            let now = Instant::now();
            let confirmed = self
                .armed
                .is_some_and(|t| now.saturating_duration_since(t) <= crate::web_session::ARM_FOR);
            if !confirmed {
                self.armed = Some(now);
                cx.notify();
                return;
            }
        }
        self.armed = None;
        self.start(window, cx);
    }

    /// Makes the page and loads the saved address (an Open press already went through `web_session::Opener`).
    pub(crate) fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_live() {
            return;
        }
        if self.team_asks {
            cx.emit(WebTabEvent::TeamAsks(self.entry_id.clone()));
            return;
        }
        let Ok(url) = self.url.clone() else {
            cx.notify();
            return;
        };
        if !self.supported {
            self.page = Page::Unsupported(unsupported_text());
            cx.notify();
            return;
        }
        let Some(home) = Origin::of(&url.url) else {
            return;
        };
        #[cfg(not(test))]
        let made = WebView::new(myxterm_webview::Config { home }).map(|(w, rx)| (w, Some(rx)));
        #[cfg(test)]
        let made: Result<_, myxterm_webview::Unsupported> = {
            let _ = home;
            let (w, log) = WebView::fake();
            self.log = Some(log);
            Ok((w, None::<futures::channel::mpsc::Receiver<Event>>))
        };
        let (web, rx) = match made {
            Ok(m) => m,
            Err(e) => {
                self.page = Page::Unsupported(match e {
                    myxterm_webview::Unsupported::NoEngine => unsupported_text(),
                    myxterm_webview::Unsupported::Failed(why) => {
                        tr!(
                            "This page can't be shown here: the web engine didn't start ({why}).",
                            why = why
                        )
                    }
                });
                cx.notify();
                return;
            }
        };
        let view = match web.attach(window, cx) {
            Ok(v) => v,
            Err(why) => {
                self.page = Page::Unsupported(tr!(
                    "This page can't be shown here: the web engine didn't start ({why}).",
                    why = why
                ));
                cx.notify();
                return;
            }
        };
        reserve(&view);
        self.background = None;
        let events = rx.map(|mut rx| {
            cx.spawn_in(window, async move |this, cx| {
                while let Some(ev) = rx.next().await {
                    if this
                        .update_in(cx, |t, window, cx| t.on_event(ev, window, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            })
        });
        web.load(&url.url);
        self.generation += 1;
        self.page = Page::Live(Box::new(LiveSlot(Live {
            web,
            view,
            _events: events,
        })));
        self.state = PageState {
            loading: true,
            ..PageState::default()
        };
        self.title.clear();
        self.cards.clear();
        cx.emit(WebTabEvent::Live);
        cx.notify();
    }

    /// Drops the page (the cap, W14): the tab is cold again and says why. Waiting dialogs are answered "cancel" by
    /// the engine's drop.
    pub(crate) fn unload(&mut self, cx: &mut Context<Self>) {
        if !self.is_live() {
            return;
        }
        self.page = Page::Cold;
        if let Some(e) = self.edited.take() {
            self.rebind(&e, cx);
        }
        self.cards.clear();
        self.state = PageState::default();
        self.title.clear();
        self.note(Note::Text(tr!(
            "Unloaded to save memory: at most {n} web pages stay loaded. Press Load page to load it again.",
            n = myxterm_webview::MAX_LIVE
        )));
        cx.notify();
    }

    fn web(&self) -> Option<&WebView> {
        match &self.page {
            Page::Live(l) => Some(&l.0.web),
            _ => None,
        }
    }

    fn note(&mut self, n: Note) {
        if self.notes.last() == Some(&n) {
            return;
        }
        self.notes.push(n);
        if self.notes.len() > MAX_NOTES {
            self.notes.remove(0);
        }
    }

    fn push_card(&mut self, card: Card) {
        if self.cards.len() >= MAX_CARDS {
            // Answered at once, never left waiting.
            match &card {
                Card::Dialog { id, .. } => {
                    if let Some(w) = self.web() {
                        w.answer_dialog(*id, DialogAnswer::Cancel);
                    }
                }
                Card::Auth { id, .. } => {
                    if let Some(w) = self.web() {
                        w.answer_auth(*id, None);
                    }
                }
                _ => {}
            }
            return;
        }
        self.cards.push_back(card);
    }

    // ---------------------------------------------------------------------------------------------- events

    /// Reads the engine's state (M4): a new page clears load errors and the dialog count; a crash is a card.
    fn read_state(&mut self) {
        let Some(new) = self.web().map(WebView::state) else {
            return;
        };
        if new.commits != self.state.commits {
            self.cards
                .retain(|c| !matches!(c, Card::Error { .. } | Card::Crashed));
            self.dialogs_seen = 0;
        }
        if new.crashed
            && !self.state.crashed
            && !self.cards.iter().any(|c| matches!(c, Card::Crashed))
        {
            self.push_card(Card::Crashed);
        }
        self.title = clean_text(&new.title, 80);
        self.state = new;
    }

    /// One page event. Nothing here moves the keyboard (W3).
    pub(crate) fn on_event(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        let _ = window;
        match ev {
            Event::Changed => {
                let was_loading = self.state.loading;
                self.read_state();
                if was_loading && !self.state.loading {
                    self.remember_auth_after_load(cx);
                }
            }
            Event::Failed(e) => {
                self.pending_auth_remember.clear();
                self.read_state();
                if !e.cancelled() {
                    self.cards.retain(|c| !matches!(c, Card::Error { .. }));
                    let text = load_error_text(&e, &self.host_label());
                    self.push_card(Card::Error { text });
                }
            }
            Event::Stopped(stop) => {
                self.pending_auth_remember.clear();
                match stop {
                Stop::Scheme(s) => self.note(Note::Text(scheme_note(&s))),
                Stop::Invalid => self.note(Note::Text(
                    tr!("Blocked an address that isn't valid (a user name in it, or a hidden character).").into(),
                )),
                Stop::OtherHost { url, host } => {
                    self.cards.retain(|c| !matches!(c, Card::OtherHost { .. }));
                    self.push_card(Card::OtherHost { url, host });
                }
                Stop::Downgrade { url, host } => {
                    self.cards.retain(|c| !matches!(c, Card::Downgrade { .. }));
                    self.push_card(Card::Downgrade { url, host });
                }
                // Only a user's click reaches us (script pop-ups are dropped by the engine): each is offered.
                Stop::NewWindow { url, .. } => self.note(Note::Popup { url }),
                }
            }
            Event::Dialog { id, kind, text, origin } => {
                self.dialogs_seen = self.dialogs_seen.saturating_add(1);
                if let DialogKind::Prompt { default } = &kind {
                    let d = clean_text(default, 200);
                    self.prompt.update(cx, |p, cx| p.set_text(&d, cx));
                }
                self.push_card(Card::Dialog {
                    id,
                    kind,
                    text: clean_text(&text, 500),
                    origin: clean_text(&origin, 120),
                });
            }
            Event::Auth { id, host, port, realm, https, retry } => {
                if retry {
                    // WebKit reports a rejected answer as a retry challenge. Never retain or reuse that password.
                    self.pending_auth_remember.clear();
                }
                // M5: the session's user name is offered only to the session's own host and port.
                let own = self
                    .home()
                    .is_some_and(|h| h.host.eq_ignore_ascii_case(&host) && h.port == port);
                if own
                    && let Some(u) = self.user.clone()
                    && self.auth_user.read(cx).text().is_empty()
                {
                    self.auth_user.update(cx, |i, cx| i.set_text(&u, cx));
                }
                let lookup_user = self.auth_user.read(cx).text();
                self.push_card(Card::Auth {
                    id,
                    host: host.clone(),
                    port,
                    realm: clean_text(&realm, 120),
                    https,
                    retry,
                    rememberable: https && self.state.loading,
                    remember: false,
                });
                if https
                    && !retry
                    && self.cards.iter().any(|card| {
                        matches!(card, Card::Auth { id: card_id, .. } if *card_id == id)
                    })
                {
                    self.load_saved_auth(id, host, port, lookup_user, cx);
                }
            }
            Event::FormSubmitted(form) => {
                let password = WebFormPassword(Rc::new(Zeroizing::new(
                    form.password().to_string(),
                )));
                self.push_card(Card::SaveWebForm {
                    origin: form.origin,
                    username: form.username,
                    password,
                    allow_http: false,
                });
            }
            Event::SignInRefused { host, proxy } => self.note(Note::Text(if proxy {
                tr!("A proxy asked for a sign-in: refused. Web tabs don't sign in to proxies.").into()
            } else {
                tr!(
                    "{host} asked for a sign-in from inside this page: refused. Only the page's own host can ask.",
                    host = clean_text(&host, 80)
                )
            })),
            Event::Files { id, multiple } => self.pick_files(id, multiple, cx),
            Event::Download { name } => self.note(Note::Text(tr!(
                "Download refused: \"{name}\". Web tabs can't save files yet.",
                name = clean_text(&name, 80)
            ))),
            Event::Denied(d) => self.note(Note::Text(match d {
                Denied::ClientCertificate => tr!("The page asked for a client certificate; web tabs don't send one.").into(),
                Denied::Camera => tr!("The page asked for the camera: denied.").into(),
                Denied::Microphone => tr!("The page asked for the microphone: denied.").into(),
                Denied::Negotiate => tr!("The page asked for a Kerberos sign-in; web tabs don't send one.").into(),
            })),
        }
        cx.notify();
    }

    /// Looks up a single saved HTTP-auth credential for this exact HTTPS host and port. The password is only placed
    /// into MyXterm's secure field; the user still presses Sign in, which is important because this webview doesn't
    /// authenticate server certificates.
    fn load_saved_auth(
        &self,
        id: u64,
        host: String,
        port: u16,
        expected_user: String,
        cx: &mut Context<Self>,
    ) {
        let generation = self.generation;
        let rx = crate::vault_io::spawn(move || read_saved_web_auth(&host, port, &expected_user));
        cx.spawn(async move |this, cx| {
            let Some((username, password)) = rx.await.ok().flatten() else {
                return;
            };
            let _ = this.update(cx, |tab, cx| {
                if tab.generation != generation
                    || !matches!(tab.cards.front(), Some(Card::Auth { id: front, .. }) if *front == id)
                {
                    return;
                }
                let current_user = tab.auth_user.read(cx).text();
                if (!current_user.is_empty() && current_user != username)
                    || !tab.auth_pass.read(cx).is_empty()
                {
                    return;
                }
                if current_user.is_empty() {
                    tab.auth_user.update(cx, |input, cx| input.set_text(&username, cx));
                }
                tab.auth_pass
                    .update(cx, |input, cx| input.set_from_secret(&password, cx));
            });
        })
        .detach();
    }

    /// Reads one unambiguous exact-origin web credential from the OS vault, then fills only after this explicit
    /// toolbar action. The current origin is checked again when the background read completes.
    fn fill_saved_login(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.committed().map(|o| o.label()) else {
            return;
        };
        let generation = self.generation;
        let lookup_origin = origin.clone();
        let rx = crate::vault_io::spawn(move || read_saved_web_form(&lookup_origin));
        cx.spawn(async move |this, cx| {
            let saved = rx.await.ok().flatten();
            let _ = this.update(cx, |tab, cx| {
                if tab.generation != generation
                    || tab.committed().is_none_or(|now| now.label() != origin)
                {
                    return;
                }
                let Some((username, password)) = saved else {
                    tab.note(Note::Text(
                        tr!("No unique saved web login matches this exact website origin.").into(),
                    ));
                    cx.notify();
                    return;
                };
                let Ok(password) = std::str::from_utf8(password.expose()) else {
                    tab.note(Note::Text(
                        tr!("The saved web password isn't valid text; no field was changed.")
                            .into(),
                    ));
                    cx.notify();
                    return;
                };
                if let Some(web) = tab.web() {
                    web.fill_login(username.as_deref(), password);
                    tab.note(Note::Text(
                        tr!("Filled the visible sign-in form. MyXterm didn't submit it.").into(),
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A successful top-level navigation settles the held secret into the OS credential store. The host and port must
    /// still match the committed page; a failed or redirected sign-in is discarded.
    fn remember_auth_after_load(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.committed() else {
            self.pending_auth_remember.clear();
            return;
        };
        let commits = self.state.commits;
        let completed: Vec<_> = std::mem::take(&mut self.pending_auth_remember)
            .into_iter()
            .filter(|p| {
                p.commits < commits
                    && p.host.eq_ignore_ascii_case(&origin.host)
                    && p.port == origin.port
            })
            .collect();
        if completed.is_empty() {
            return;
        }
        let rx = crate::vault_io::spawn(move || {
            completed
                .into_iter()
                .map(save_web_auth_password)
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let saved = rx
                .await
                .ok()
                .unwrap_or_else(|| vec![Err(crate::vault_io::lost().to_string())]);
            let store_name = crate::credentials_view::store_name();
            let mut messages = Vec::with_capacity(saved.len());
            for result in saved {
                let (message, _) = myxterm_vault::remember::notice(&result, store_name);
                messages.push(message);
            }
            let _ = this.update(cx, |tab, cx| {
                tab.note(Note::Text(messages.join(" ")));
                cx.notify();
            });
        })
        .detach();
    }

    /// The file input's picker: ours, titled with the host (and PROD) (W7).
    fn pick_files(&mut self, id: u64, multiple: bool, cx: &mut Context<Self>) {
        let host = self.host_label();
        let prompt = if self.prod {
            tr!("PROD · Choose files for {host}", host = host)
        } else {
            tr!("Choose files for {host}", host = host)
        };
        let generation = self.generation;
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let files = match rx.await {
                Ok(Ok(Some(paths))) => paths,
                _ => Vec::new(),
            };
            let _ = this.update(cx, |t, _| {
                if t.generation == generation
                    && let Some(w) = t.web()
                {
                    w.answer_files(id, files);
                }
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------------------------------------- actions

    fn copy(&self, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Copy address: the engine's committed address when a page is shown, else the saved one (W12: an ordinary copy).
    pub(crate) fn copy_address(&mut self, cx: &mut Context<Self>) {
        let url = self
            .web()
            .and_then(WebView::committed_url)
            .or_else(|| self.url.as_ref().ok().map(|u| u.url.clone()));
        if let Some(u) = url {
            self.copy(u, cx);
            cx.emit(WebTabEvent::Toast(tr!(
                "Copied the address of \"{name}\".",
                name = self.name
            )));
        }
    }

    fn copy_user(&mut self, cx: &mut Context<Self>) {
        self.read_state();
        if self.off_host() {
            return;
        }
        cx.emit(WebTabEvent::CopyUser(self.entry_id.clone()));
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.read_state();
        if self.state.posted {
            if !self.cards.iter().any(|c| matches!(c, Card::Repost)) {
                self.push_card(Card::Repost);
            }
            cx.notify();
            return;
        }
        if let Some(w) = self.web() {
            w.reload();
        }
    }

    /// The front card's answer. `ok`: its main button; `false`: Cancel / Stay / Close.
    pub(crate) fn answer(&mut self, ok: bool, window: &mut Window, cx: &mut Context<Self>) {
        let on_card = self.card_has_focus(window, cx);
        let Some(card) = self.cards.pop_front() else {
            return;
        };
        match card {
            Card::OtherHost { url, host } | Card::Downgrade { url, host } => {
                if ok && let Some(w) = self.web() {
                    w.allow_host(&host);
                    w.load(&url);
                }
            }
            Card::Dialog { id, kind, .. } => {
                let answer = match (ok, &kind) {
                    (true, DialogKind::Prompt { .. }) => {
                        DialogAnswer::Ok(self.prompt.update(cx, |p, cx| p.take_text(cx)))
                    }
                    (true, _) => DialogAnswer::Ok(String::new()),
                    (false, _) => DialogAnswer::Cancel,
                };
                if let Some(w) = self.web() {
                    w.answer_dialog(id, answer);
                }
            }
            Card::Auth {
                id,
                host,
                port,
                https,
                remember,
                ..
            } => {
                let user = self.auth_user.read(cx).text();
                let pass = self.auth_pass.update(cx, |p, cx| p.take_zeroizing(cx));
                // M5: nothing typed for one sign-in waits in the field for the next one.
                self.auth_user.update(cx, |i, cx| i.set_text("", cx));
                let pending =
                    (ok && https && remember && !user.trim().is_empty() && !pass.is_empty()).then(
                        || PendingAuthRemember {
                            id,
                            host,
                            port,
                            username: user.trim().to_string(),
                            password: myxterm_vault::Secret::from_slice(pass.as_bytes()),
                            commits: self.state.commits,
                        },
                    );
                let mut accepted = false;
                if let Some(w) = self.web() {
                    if ok && !user.trim().is_empty() {
                        w.answer_auth(id, Some((user.trim(), pass.as_str())));
                        accepted = true;
                    } else {
                        w.answer_auth(id, None);
                        self.note(Note::Text(
                            tr!("Sign-in cancelled. Reload to sign in again.").into(),
                        ));
                    }
                }
                if accepted && let Some(pending) = pending {
                    let pending_id = pending.id;
                    if self.pending_auth_remember.len() >= MAX_CARDS {
                        self.pending_auth_remember.remove(0);
                    }
                    self.pending_auth_remember.push(pending);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(WEB_AUTH_REMEMBER_TIMEOUT)
                            .await;
                        let _ = this.update(cx, |tab, _| {
                            tab.pending_auth_remember
                                .retain(|pending| pending.id != pending_id);
                        });
                    })
                    .detach();
                }
            }
            Card::SaveWebForm {
                origin,
                username,
                password,
                allow_http,
            } => {
                if ok && origin.starts_with("http://") && !allow_http {
                    self.cards.push_front(Card::SaveWebForm {
                        origin,
                        username,
                        password,
                        allow_http,
                    });
                    self.note(Note::Text(
                        tr!("Not saved: this site uses plain HTTP. Tick the separate unencrypted-storage option and press Save again.").into(),
                    ));
                } else if ok {
                    let password = myxterm_vault::Secret::from_slice(password.0.as_bytes());
                    let rx = crate::vault_io::spawn(move || {
                        save_web_form_password(&origin, &username, password, allow_http)
                    });
                    cx.spawn(async move |this, cx| {
                        let result = rx
                            .await
                            .unwrap_or_else(|_| Err(crate::vault_io::lost().to_string()));
                        let _ = this.update(cx, |tab, cx| {
                            match result {
                                Ok(label) => tab.note(Note::Text(tr!("Saved the web login “{label}” in the system credential store.", label = label).into())),
                                Err(error) => tab.note(Note::Text(tr!("Couldn't save the web login: {error}", error = error).into())),
                            }
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
            Card::Error { .. } | Card::Crashed => {
                if ok {
                    self.retry(window, cx);
                }
            }
            Card::Repost => {
                if ok && let Some(w) = self.web() {
                    w.reload();
                }
            }
        }
        self.after_card(on_card, window, cx);
        cx.notify();
    }

    /// "Stop dialogs from this page" (S8): this dialog and any other waiting are answered "cancel", and the engine
    /// answers the page's next ones the same way until another page is shown.
    fn mute_dialogs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_card = self.card_has_focus(window, cx);
        if let Some(w) = self.web() {
            w.mute_dialogs();
        }
        let ids: Vec<u64> = self
            .cards
            .iter()
            .filter_map(|c| match c {
                Card::Dialog { id, .. } => Some(*id),
                _ => None,
            })
            .collect();
        self.cards.retain(|c| !matches!(c, Card::Dialog { .. }));
        if let Some(w) = self.web() {
            for id in ids {
                w.answer_dialog(id, DialogAnswer::Cancel);
            }
        }
        self.prompt.update(cx, |p, cx| p.set_text("", cx));
        self.after_card(on_card, window, cx);
        cx.notify();
    }

    /// After a card was answered with the keyboard on it: the next card's safe stop, or (the last card gone) the page
    /// if the keyboard came from there, else the tab.
    fn after_card(&mut self, on_card: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !on_card {
            return;
        }
        let mute = self.dialogs_seen >= 2;
        if let Some(next) = self.cards.front() {
            let h = self.card_handle(next.entry_stop(mute), cx);
            window.focus(&h, cx);
            return;
        }
        match &self.page {
            Page::Live(l) if self.from_page => {
                let h = l.0.view.focus_handle(cx);
                window.focus(&h, cx);
                self.from_page = false;
            }
            _ => window.focus(&self.focus, cx),
        }
    }

    /// Retry after an error or a crash: the committed address if there is one, else the saved one; never by itself.
    fn retry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self
            .web()
            .and_then(WebView::committed_url)
            .or_else(|| self.url.as_ref().ok().map(|u| u.url.clone()));
        match (self.web(), url) {
            (Some(w), Some(u)) => w.load(&u),
            (None, _) => self.press_load(window, cx),
            _ => {}
        }
    }

    fn open_popup(&mut self, url: &str) {
        let Some(o) = Origin::of(url) else { return };
        if let Some(w) = self.web() {
            let home = self.home();
            if home.as_ref().is_some_and(|h| h.host == o.host) {
                w.load(url);
            } else {
                self.cards.push_back(Card::OtherHost {
                    url: url.to_string(),
                    host: o.host,
                });
            }
        }
        self.notes
            .retain(|n| !matches!(n, Note::Popup { url: u } if u == url));
    }

    // ---------------------------------------------------------------------------------------------- keyboard (M6)

    fn card_handle(&self, stop: CardStop, cx: &App) -> FocusHandle {
        match stop {
            CardStop::Prompt => self.prompt.read(cx).focus_handle(cx),
            CardStop::User => self.auth_user.read(cx).focus_handle(cx),
            CardStop::Password => self.auth_pass.read(cx).focus_handle(cx),
            CardStop::Remember => self.handles.remember.clone(),
            CardStop::Cancel => self.handles.cancel.clone(),
            CardStop::Extra => self.handles.extra.clone(),
            CardStop::Mute => self.handles.mute.clone(),
            CardStop::Ok => self.handles.ok.clone(),
        }
    }

    fn strip_handle(&self, stop: StripStop) -> FocusHandle {
        match stop {
            StripStop::Back => self.handles.back.clone(),
            StripStop::Forward => self.handles.forward.clone(),
            StripStop::Reload => self.handles.reload.clone(),
            StripStop::CopyAddress => self.handles.copy_address.clone(),
            StripStop::CopyUser => self.handles.copy_user.clone(),
            StripStop::FillLogin => self.handles.fill_login.clone(),
            StripStop::Note(i, b) => self.handles.notes[i.min(MAX_NOTES - 1)][b.min(2)].clone(),
        }
    }

    fn front_card_stops(&self) -> Vec<CardStop> {
        self.cards
            .front()
            .map(|c| card_stops(c, self.dialogs_seen >= 2))
            .unwrap_or_default()
    }

    fn strip_stops(&self) -> Vec<StripStop> {
        let mut v = Vec::new();
        if self.is_live() {
            v.extend([StripStop::Back, StripStop::Forward, StripStop::Reload]);
        }
        v.extend([StripStop::CopyAddress, StripStop::CopyUser]);
        if self.is_live() && self.committed().is_some() {
            v.push(StripStop::FillLogin);
        }
        for (i, n) in self.notes.iter().enumerate() {
            if matches!(n, Note::Popup { .. }) {
                v.extend([StripStop::Note(i, 0), StripStop::Note(i, 1)]);
            }
            v.push(StripStop::Note(i, 2));
        }
        v
    }

    fn focused_card_stop(&self, window: &Window, cx: &App) -> Option<CardStop> {
        self.front_card_stops()
            .into_iter()
            .find(|s| self.card_handle(*s, cx).contains_focused(window, cx))
    }

    fn focused_strip_stop(&self, window: &Window) -> Option<StripStop> {
        self.strip_stops()
            .into_iter()
            .find(|s| self.strip_handle(*s).is_focused(window))
    }

    fn card_has_focus(&self, window: &Window, cx: &App) -> bool {
        self.focused_card_stop(window, cx).is_some()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn page_has_focus(&self, window: &Window, cx: &App) -> bool {
        match &self.page {
            Page::Live(l) => l.0.view.focus_handle(cx).is_focused(window),
            _ => false,
        }
    }

    /// F6 / ⌘L (M6): from the page (or anywhere in the tab) to the front card's safe stop, or to the strip when there
    /// is no card; from the card or the strip back to the page.
    pub(crate) fn focus_controls(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_controls =
            self.card_has_focus(window, cx) || self.focused_strip_stop(window).is_some();
        if in_controls {
            if let Page::Live(l) = &self.page {
                let h = l.0.view.focus_handle(cx);
                window.focus(&h, cx);
            }
            self.from_page = false;
        } else {
            self.from_page = self.page_has_focus(window, cx);
            let mute = self.dialogs_seen >= 2;
            let h = match self.cards.front() {
                Some(card) => self.card_handle(card.entry_stop(mute), cx),
                None => self.strip_handle(self.strip_stops()[0]),
            };
            window.focus(&h, cx);
        }
        cx.notify();
    }

    /// Tab / Shift+Tab inside the card or the strip: the next or previous stop there, wrapping. Elsewhere it goes on
    /// to the workspace.
    fn tab_action(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.focused_card_stop(window, cx) {
            let stops = self.front_card_stops();
            let i = stops.iter().position(|s| *s == at);
            if let Some(j) = crate::session_editor::step(stops.len(), i, !back) {
                let h = self.card_handle(stops[j], cx);
                window.focus(&h, cx);
            }
        } else if let Some(at) = self.focused_strip_stop(window) {
            let stops = self.strip_stops();
            let i = stops.iter().position(|s| *s == at);
            if let Some(j) = crate::session_editor::step(stops.len(), i, !back) {
                let h = self.strip_handle(stops[j]);
                window.focus(&h, cx);
            }
        } else {
            cx.propagate();
        }
    }

    /// Keys seen before the focused control: Tab on a card (its text fields included) or the strip stays there; Esc
    /// anywhere on a card is Cancel / Stay. Keys in the page never come here first (the page has them).
    fn key_capture(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &ev.keystroke;
        let on_card = self.card_has_focus(window, cx);
        let on_strip = !on_card && self.focused_strip_stop(window).is_some();
        if (on_card || on_strip) && k.key == "tab" && plain_tab(&k.modifiers) {
            self.tab_action(k.modifiers.shift, window, cx);
            cx.stop_propagation();
        } else if on_card
            && self.focused_card_stop(window, cx) == Some(CardStop::Remember)
            && !k.modifiers.modified()
            && k.key == "space"
        {
            self.toggle_auth_remember(cx);
            window.prevent_default();
            cx.stop_propagation();
        } else if on_card
            && self.focused_card_stop(window, cx) == Some(CardStop::Remember)
            && !k.modifiers.modified()
            && k.key == "enter"
        {
            window.prevent_default();
            cx.stop_propagation();
        } else if on_card && k.key == "escape" && !k.modifiers.modified() {
            self.answer(false, window, cx);
            cx.stop_propagation();
        }
    }

    fn toggle_auth_remember(&mut self, cx: &mut Context<Self>) {
        if let Some(Card::Auth {
            remember,
            rememberable: true,
            ..
        }) = self.cards.front_mut()
        {
            *remember = !*remember;
            cx.notify();
        } else if let Some(Card::SaveWebForm { allow_http, .. }) = self.cards.front_mut() {
            *allow_http = !*allow_http;
            cx.notify();
        }
    }
}

/// W12's words on a system without the engine.
fn unsupported_text() -> String {
    tr!("Web pages in a tab aren't available on this system yet. Copy the address to open it elsewhere; MyXterm doesn't start a browser.").into()
}

/// A refused link's note (S16): what the address is, in words.
fn scheme_note(scheme: &str) -> String {
    match scheme {
        "file" => tr!(
            "Blocked a link to a file on this computer (file:). Web tabs open http and https only."
        )
        .into(),
        "data" | "blob" | "javascript" | "about" => tr!(
            "Blocked a \"{scheme}:\" address as a page of its own. Web tabs open http and https only.",
            scheme = scheme
        ),
        _ => tr!(
            "Blocked a link to \"{scheme}:\": it would open another program. Web tabs open http and https only.",
            scheme = clean_text(scheme, 24)
        ),
    }
}

/// A load error in words. A TLS handshake the engine refuses gets its own text (W12, M8): it is the old firmware's
/// usual failure, and the system's sentence doesn't say what to do.
fn load_error_text(e: &LoadError, host: &str) -> String {
    // NSURLErrorSecureConnectionFailed, and the TLS protocol errors of the Security framework (errSSL*).
    let old_tls = (e.domain == "NSURLErrorDomain" && e.code == -1200)
        || (e.domain == "NSOSStatusErrorDomain" && (-9860..=-9800).contains(&e.code));
    if old_tls {
        return tr!(
            "{host} offered no TLS version or cipher this system's web engine accepts (old firmware often offers only TLS 1.0 or 1.1). MyXterm can't lower the engine's minimum: update the device's TLS settings, or use its SSH or serial console.",
            host = host
        );
    }
    clean_text(&e.text, 300)
}

/// A stored web password is scoped to the exact `host:port` string, never a wildcard or a sibling port. Ambiguous
/// matches are left for the user to enter manually.
fn read_saved_web_auth(
    host: &str,
    port: u16,
    expected_user: &str,
) -> Option<(String, myxterm_vault::Secret)> {
    let endpoint = format!("{host}:{port}");
    let store = crate::ssh_tab::opened_store().ok()?;
    let mut found = None;
    for row in store
        .list()
        .iter()
        .filter(|row| row.kind == myxterm_vault::Kind::Password && !row.asks_first())
    {
        if row.provider.is_some() {
            continue;
        }
        let details = match store.details(&row.id) {
            Ok(details) => details,
            Err(_) => continue,
        };
        let Some(username) = details.username.as_deref() else {
            continue;
        };
        if details.source.is_some()
            || details.hosts.len() != 1
            || !details.hosts[0].eq_ignore_ascii_case(&endpoint)
            || (!expected_user.is_empty() && username != expected_user)
        {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(row.id.clone());
    }
    let id = found?;
    let release = store.release_for_host(&id, &endpoint).ok()?;
    Some((release.username?, release.secret))
}

/// Reads a single saved HTML-form login for this exact HTTP(S) origin. Credentials that need per-use confirmation,
/// come from an external provider, or are ambiguous are left for the user to enter manually.
fn read_saved_web_form(origin: &str) -> Option<(Option<String>, myxterm_vault::Secret)> {
    let store = crate::ssh_tab::opened_store().ok()?;
    let mut found = None;
    for row in store
        .list()
        .iter()
        .filter(|row| row.kind == myxterm_vault::Kind::WebPassword && !row.asks_first())
    {
        if row.provider.is_some() {
            continue;
        }
        let details = match store.details(&row.id) {
            Ok(details) => details,
            Err(_) => continue,
        };
        if details.source.is_some() || details.hosts.as_slice() != [origin] {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(row.id.clone());
    }
    let release = store.release_for_web_origin(&found?, origin).ok()?;
    Some((release.username, release.secret))
}

/// Adds a password the person explicitly chose to save. Only the exact page origin is stored; HTTP additionally
/// requires the separate checkbox on the save card.
fn save_web_form_password(
    origin: &str,
    username: &str,
    password: myxterm_vault::Secret,
    allow_http: bool,
) -> Result<String, String> {
    let parsed = Origin::of(origin).ok_or_else(|| "the web page origin is invalid".to_string())?;
    let default_port = if parsed.https { 443 } else { 80 };
    let label = myxterm_vault::credentials::default_label(
        (!username.is_empty()).then_some(username),
        &parsed.host,
        (parsed.port != default_port).then_some(parsed.port),
    );
    let _one_at_a_time = crate::vault_io::write_lock();
    let mut store = crate::credentials_view::open_store()?;
    let id = store
        .remember_web(&label, Some(username), origin, &password, allow_http)
        .map_err(|error| error.to_string())?;
    if let Ok(details) = store.details(&id) {
        crate::vault_io::remember_details(&details);
    }
    Ok(label)
}

/// Writes one explicitly selected password after the web server accepted the sign-in. Its exact host and port are the
/// entire scope; no site data, cookies, or unencrypted HTTP passwords are saved.
fn save_web_auth_password(pending: PendingAuthRemember) -> Result<(String, String), String> {
    let endpoint = format!("{}:{}", pending.host, pending.port);
    let label = myxterm_vault::credentials::default_label(
        Some(&pending.username),
        &pending.host,
        Some(pending.port),
    );
    let held = myxterm_vault::remember::Held::new(
        pending.password,
        Some(&pending.username),
        &endpoint,
        &label,
        false,
    );
    let _one_at_a_time = crate::vault_io::write_lock();
    let mut store = crate::credentials_view::open_store()?;
    let (id, label) = held.store(&mut store).map_err(|error| error.to_string())?;
    if let Ok(details) = store.details(&id) {
        crate::vault_io::remember_details(&details);
    }
    Ok((id, label))
}

// --------------------------------------------------------------------------------------------------- render

impl WebTab {
    /// A strip button that the keyboard can reach (M6).
    fn strip_btn(
        &self,
        id: &'static str,
        label: impl Into<gpui::SharedString>,
        stop: StripStop,
    ) -> gpui::Stateful<gpui::Div> {
        crate::workspace::focusable_flat(strip_button(id, label))
            .debug_selector(move || id.to_string())
            .track_focus(&self.strip_handle(stop))
    }

    fn strip(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let live = self.is_live();
        let https = self.https();
        let committed = self.committed();
        let identity = match (&committed, self.home()) {
            (Some(c), Some(h)) if c.host != h.host => {
                tr!(
                    "left {home} → {now}",
                    home = fit_identity(&h.host, IDENTITY_CHARS / 2),
                    now = fit_identity(&c.label(), IDENTITY_CHARS / 2)
                )
            }
            (Some(c), _) => fit_identity(&c.label(), IDENTITY_CHARS),
            (None, Some(h)) => fit_identity(&h.label(), IDENTITY_CHARS),
            (None, None) => tr!("no valid address").into(),
        };
        let (back, fwd) = (self.state.can_go_back, self.state.can_go_forward);
        let off = self.off_host();
        div()
            .id("web-strip")
            .h(px(size::IDENTITY_STRIP))
            .px_2()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .overflow_hidden()
            .bg(c(color::APP))
            .border_b_1()
            .border_color(c(if self.prod {
                color::PROD
            } else {
                color::BORDER
            }))
            .text_size(px(size::UI_SECONDARY))
            .text_color(c(color::TEXT_SECONDARY))
            .when_some(self.env.clone(), |d, env| {
                d.child(
                    div()
                        .flex_none()
                        .child(crate::workspace::env_plate(&env, true)),
                )
            })
            .child(
                div()
                    .id("web-origin")
                    .flex_shrink(1.0)
                    .min_w(px(80.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .font_family(theme::MONO_FONT)
                    .text_color(c(if off { color::WARN } else { color::TEXT }))
                    .child(identity),
            )
            .when(!https, |d| {
                d.child(div().flex_none().child(crate::workspace::plate(
                    tr!("HTTP · not encrypted").into(),
                    if self.prod { color::PROD } else { color::WARN },
                    self.prod,
                )))
            })
            .when(https && live && committed.is_some(), |d| {
                d.child(crate::workspace::plate(
                    tr!(safety, "HTTPS · certificate not checked").into(),
                    if self.prod { color::PROD } else { color::WARN },
                    self.prod,
                ))
            })
            .when(!live, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(c(color::TEXT_TERTIARY))
                        .child(tr!("not loaded")),
                )
            })
            // The page's own title, labelled as the page's (S12): it is remote text, never the identity.
            .child(
                div()
                    .id("web-page-title")
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(c(color::TEXT_TERTIARY))
                    .when(!self.title.is_empty(), |d| {
                        d.child(tr!("page title: {title}", title = self.title.clone()))
                    }),
            )
            .when(live, |d| {
                d.child(
                    self.strip_btn("web-back", tr!(ctx = "web", "Back"), StripStop::Back)
                        .flex_none()
                        .when(!back, |b| b.opacity(0.4))
                        .on_click(cx.listener(|t, _, _, _| {
                            if let Some(w) = t.web() {
                                w.back();
                            }
                        })),
                )
                .child(
                    self.strip_btn(
                        "web-forward",
                        tr!(ctx = "web", "Forward"),
                        StripStop::Forward,
                    )
                    .flex_none()
                    .when(!fwd, |b| b.opacity(0.4))
                    .on_click(cx.listener(|t, _, _, _| {
                        if let Some(w) = t.web() {
                            w.forward();
                        }
                    })),
                )
                .child(if self.state.loading {
                    self.strip_btn("web-stop", tr!(ctx = "web", "Stop"), StripStop::Reload)
                        .flex_none()
                        .on_click(cx.listener(|t, _, _, cx| {
                            if let Some(w) = t.web() {
                                w.stop();
                            }
                            cx.notify();
                        }))
                } else {
                    self.strip_btn("web-reload", tr!(ctx = "web", "Reload"), StripStop::Reload)
                        .flex_none()
                        .on_click(cx.listener(|t, _, _, cx| t.reload(cx)))
                })
            })
            .child(
                self.strip_btn(
                    "web-copy-address",
                    tr!(ctx = "web", "Copy address"),
                    StripStop::CopyAddress,
                )
                .flex_none()
                .on_click(cx.listener(|t, _, _, cx| t.copy_address(cx))),
            )
            .child(
                self.strip_btn(
                    "web-copy-user",
                    tr!(ctx = "web", "Copy user"),
                    StripStop::CopyUser,
                )
                .flex_none()
                .when(off, |b| b.opacity(0.4))
                .on_click(cx.listener(|t, _, _, cx| t.copy_user(cx))),
            )
            .when(live && committed.is_some(), |d| {
                d.child(
                    self.strip_btn(
                        "web-fill-saved-login",
                        tr!(ctx = "web", "Fill saved login"),
                        StripStop::FillLogin,
                    )
                    .flex_none()
                    .on_click(cx.listener(|t, _, _, cx| t.fill_saved_login(cx))),
                )
            })
            .into_any_element()
    }

    fn notes_rows(&self, cx: &mut Context<Self>) -> Vec<gpui::AnyElement> {
        self.notes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let row = div()
                    .id(("web-note", i))
                    .role(gpui::Role::Status)
                    .min_h(px(24.0))
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .bg(c(color::APP))
                    .border_b_1()
                    .border_color(c(color::BORDER))
                    .text_size(px(size::UI_SECONDARY));
                let row = match n {
                    Note::Popup { url } => {
                        let (u1, u2) = (url.clone(), url.clone());
                        let shown = Origin::of(url).map(|o| o.label()).unwrap_or_default();
                        row.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(tr!("Pop-up blocked: {host}", host = shown)),
                        )
                        .child(
                            self.strip_btn(
                                "web-popup-open",
                                tr!("Open in this tab"),
                                StripStop::Note(i, 0),
                            )
                            .on_click(cx.listener(
                                move |t, _, _, cx| {
                                    t.open_popup(&u1);
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            self.strip_btn(
                                "web-popup-copy",
                                tr!(ctx = "web", "Copy link"),
                                StripStop::Note(i, 1),
                            )
                            .on_click(cx.listener(move |t, _, _, cx| t.copy(u2.clone(), cx))),
                        )
                    }
                    Note::Text(t) => row.child(div().flex_1().min_w_0().child(t.clone())),
                };
                row.child(
                    self.strip_btn(
                        "web-note-dismiss",
                        tr!(ctx = "web", "Dismiss"),
                        StripStop::Note(i, 2),
                    )
                    .on_click(cx.listener(move |t, _, _, cx| {
                        if i < t.notes.len() {
                            t.notes.remove(i);
                        }
                        cx.notify();
                    })),
                )
                .into_any_element()
            })
            .collect()
    }

    fn card_view(&self, card: &Card, cx: &mut Context<Self>) -> gpui::Div {
        let h = |stop: CardStop| self.card_handle(stop, cx);
        let btn = |id: &'static str,
                   label: String,
                   kind: ButtonKind,
                   ok: bool,
                   focus: FocusHandle,
                   cx: &mut Context<Self>| {
            Workspace::button_kind(id, "", label, kind)
                .debug_selector(move || id.to_string())
                .track_focus(&focus)
                .on_click(cx.listener(move |t, _, window, cx| t.answer(ok, window, cx)))
        };
        let (f_cancel, f_extra, f_mute, f_ok) = (
            h(CardStop::Cancel),
            h(CardStop::Extra),
            h(CardStop::Mute),
            h(CardStop::Ok),
        );
        let row = || div().flex().flex_wrap().gap_2().justify_end();
        let text = |t: String| div().text_color(c(color::TEXT_SECONDARY)).child(t);
        // How the keyboard gets here from the page (M6); a card never takes it by itself (W3).
        let keys = crate::keybinds::labels("web-tab-controls");
        let keys = chrome::note(
            if keys.is_empty() {
                tr!("Esc: cancel").to_string()
            } else {
                tr!(
                    "{keys}: between the page and this card · Esc: cancel",
                    keys = keys
                )
            },
            color::TEXT_TERTIARY,
        );
        let frame =
            |title: String, body: gpui::Div| chrome::card_frame(self.prod, title, body.child(keys));
        match card {
            Card::OtherHost { url, host } => {
                let u = url.clone();
                frame(
                    tr!("The page wants to go to another host").into(),
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(text(tr!(
                            "{host} isn't this session's host. Open here lets this tab go to {host} for as long as it is open; the strip shows that you left {home}.",
                            host = host,
                            home = self.home().map(|h| h.host).unwrap_or_default()
                        )))
                        .child(div().font_family(theme::MONO_FONT).child(clean_text(url, 200)))
                        .child(
                            row()
                                .child(btn("web-card-stay", tr!(ctx = "web", "Stay").into(), ButtonKind::Secondary, false, f_cancel, cx))
                                .child(
                                    Workspace::button_kind("web-card-copy", "", tr!(ctx = "web", "Copy link"), ButtonKind::Secondary)
                                        .track_focus(&f_extra)
                                        .on_click(cx.listener(move |t, _, window, cx| {
                                            t.copy(u.clone(), cx);
                                            t.answer(false, window, cx);
                                        })),
                                )
                                .child(btn("web-card-open", tr!("Open here").into(), ButtonKind::Secondary, true, f_ok, cx)),
                        ),
                )
            }
            Card::Downgrade { host, .. } => frame(
                tr!(safety, "The page wants to leave HTTPS").into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(text(tr!(
                        safety,
                        "{host} asks to continue over plain HTTP: what you type there would travel unencrypted.",
                        host = host
                    )))
                    .child(
                        row()
                            .child(btn("web-card-stay", tr!(button, ctx = "leaving HTTPS", "Stay").into(), ButtonKind::Secondary, false, f_cancel, cx))
                            .child(btn("web-card-open", tr!(safety, "Continue over HTTP").into(), ButtonKind::Secondary, true, f_ok, cx)),
                    ),
            ),
            Card::Dialog { kind, text: msg, origin, .. } => {
                let title = match kind {
                    DialogKind::Alert => tr!("The page says"),
                    DialogKind::Confirm | DialogKind::Prompt { .. } => tr!("The page asks"),
                };
                let mute = self.dialogs_seen >= 2;
                frame(
                    title.into(),
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .when(!origin.is_empty(), |d| {
                            d.child(
                                div()
                                    .font_family(theme::MONO_FONT)
                                    .text_color(c(color::TEXT_SECONDARY))
                                    .child(tr!("from {origin}", origin = origin.clone())),
                            )
                        })
                        .child(div().child(msg.clone()))
                        .when(matches!(kind, DialogKind::Prompt { .. }), |d| d.child(self.prompt.clone()))
                        .child(
                            row()
                                .when(!matches!(kind, DialogKind::Alert), |r| {
                                    r.child(btn("web-card-cancel", tr!(ctx = "web", "Cancel").into(), ButtonKind::Secondary, false, f_cancel.clone(), cx))
                                })
                                .when(mute, |r| {
                                    r.child(
                                        Workspace::button_kind("web-card-mute", "", tr!("Stop dialogs from this page"), ButtonKind::Secondary)
                                            .debug_selector(|| "web-card-mute".into())
                                            .track_focus(&f_mute)
                                            .on_click(cx.listener(|t, _, window, cx| t.mute_dialogs(window, cx))),
                                    )
                                })
                                .child(btn("web-card-ok", tr!(ctx = "web", "OK").into(), ButtonKind::Secondary, true, f_ok, cx)),
                        ),
                )
            }
            Card::Auth {
                host,
                port,
                realm,
                https,
                retry,
                rememberable,
                remember,
                ..
            } => {
                let user = self.auth_user.read(cx).text();
                let remember_label = tr!(
                    "Remember this password in the {store} as \u{201c}{label}\u{201d} (stored only after a successful sign-in)",
                    store = crate::credentials_view::store_name(),
                    label = myxterm_vault::credentials::default_label(
                        (!user.is_empty()).then_some(user.as_str()),
                        host,
                        Some(*port)
                    )
                );
                frame(
                    tr!("Sign in to {host}:{port}", host = host, port = port),
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .when(!realm.is_empty(), |d| {
                            d.child(text(tr!("The server says: {realm}", realm = realm)))
                        })
                        .when(*retry, |d| {
                            d.child(chrome::note(tr!("The user name or password was refused."), color::ERROR))
                        })
                        .when(*https, |d| {
                            d.child(chrome::note(
                                tr!(safety, "HTTPS · certificate not checked"),
                                if self.prod { color::PROD } else { color::WARN },
                            ))
                        })
                        .when(!https, |d| {
                            d.child(chrome::note(
                                tr!(safety, "This sign-in travels unencrypted (HTTP)."),
                                if self.prod { color::PROD } else { color::WARN },
                            ))
                        })
                        .child(self.auth_user.clone())
                        .child(self.auth_pass.clone())
                        .when(*rememberable, |d| {
                            let on = *remember;
                            d.child(
                                crate::workspace::focusable_flat(div().id("web-auth-remember"))
                                    .track_focus(&h(CardStop::Remember))
                                    .role(gpui::Role::CheckBox)
                                    .aria_label(remember_label.clone())
                                    .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_h(px(24.0))
                                    .px_1()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|tab, event: &gpui::ClickEvent, _, cx| {
                                        if let gpui::ClickEvent::Keyboard(key) = event
                                            && key.button == gpui::KeyboardButton::Enter
                                        {
                                            return;
                                        }
                                        tab.toggle_auth_remember(cx);
                                    }))
                                    .child(crate::auth_card::check_mark(on))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(size::UI_SECONDARY))
                                            .text_color(c(color::TEXT))
                                            .child(remember_label.clone()),
                                    ),
                            )
                        })
                        .when(!rememberable, |d| {
                            d.child(chrome::note(
                                tr!("MyXterm doesn't save this password."),
                                color::TEXT_TERTIARY,
                            ))
                        })
                        .child(
                            row()
                                .child(btn("web-card-cancel", tr!(ctx = "web", "Cancel").into(), ButtonKind::Secondary, false, f_cancel, cx))
                                .child(btn("web-card-ok", tr!("Sign in").into(), ButtonKind::Secondary, true, f_ok, cx)),
                        ),
                )
            }
            Card::SaveWebForm {
                origin,
                username,
                allow_http,
                ..
            } => {
                let insecure = origin.starts_with("http://");
                let label = if username.is_empty() {
                    tr!("Save the password for {origin} only?", origin = origin.clone())
                } else {
                    tr!("Save this login for {origin}?", origin = origin.clone())
                };
                frame(
                    label,
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(text(if username.is_empty() {
                            tr!("No user name was detected in the submitted form.").into()
                        } else {
                            tr!("Login name: {username}", username = clean_text(username, 120))
                        }))
                        .child(div().font_family(theme::MONO_FONT).child(origin.clone()))
                        .when(insecure, |d| {
                            d.child(chrome::note(
                                tr!(safety, "HTTP · the password travelled without encryption."),
                                color::WARN,
                            ))
                        })
                        .when(!insecure, |d| {
                            d.child(chrome::note(
                                tr!(safety, "HTTPS · server certificate validation is disabled in this web tab."),
                                color::WARN,
                            ))
                        })
                        .when(insecure, |d| {
                            let on = *allow_http;
                            d.child(
                                crate::workspace::focusable_flat(div().id("web-form-allow-http"))
                                    .track_focus(&h(CardStop::Remember))
                                    .role(gpui::Role::CheckBox)
                                    .aria_label(tr!(safety, "Allow storing this password for unencrypted HTTP").to_string())
                                    .aria_toggled(if on { gpui::Toggled::True } else { gpui::Toggled::False })
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_h(px(24.0))
                                    .px_1()
                                    .rounded(px(size::R_SM))
                                    .cursor_pointer()
                                    .on_click(cx.listener(|tab, event: &gpui::ClickEvent, _, cx| {
                                        if let gpui::ClickEvent::Keyboard(key) = event
                                            && key.button == gpui::KeyboardButton::Enter
                                        {
                                            return;
                                        }
                                        tab.toggle_auth_remember(cx);
                                    }))
                                    .child(crate::auth_card::check_mark(on))
                                    .child(div().min_w_0().text_size(px(size::UI_SECONDARY)).child(
                                        tr!(safety, "Allow storing this password without encryption for this exact origin"),
                                    )),
                            )
                        })
                        .child(
                            row()
                                .child(btn("web-form-dont-save", tr!(ctx = "web", "Don't save").into(), ButtonKind::Secondary, false, f_cancel, cx))
                                .child(btn("web-form-save", tr!(ctx = "web", "Save login").into(), ButtonKind::Secondary, true, f_ok, cx)),
                        ),
                )
            }
            Card::Error { text: t } => frame(
                tr!("The page couldn't load").into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(text(t.clone()))
                    .child(
                        row()
                            .child(btn("web-card-cancel", tr!(ctx = "web", "Dismiss").into(), ButtonKind::Secondary, false, f_cancel, cx))
                            .child(btn("web-card-retry", tr!(ctx = "web", "Retry").into(), ButtonKind::Secondary, true, f_ok, cx)),
                    ),
            ),
            Card::Crashed => frame(
                tr!("The page stopped").into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(text(tr!("Its web process ended. MyXterm doesn't reload it by itself.").into()))
                    .child(
                        row()
                            .child(btn("web-card-cancel", tr!(ctx = "web", "Dismiss").into(), ButtonKind::Secondary, false, f_cancel, cx))
                            .child(btn("web-card-retry", tr!(ctx = "web", "Retry").into(), ButtonKind::Secondary, true, f_ok, cx)),
                    ),
            ),
            Card::Repost => frame(
                tr!("Send the form again?").into(),
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(text(tr!(
                        "This page is the result of a form. Reloading sends the form to {host} again.",
                        host = self.host_label()
                    )))
                    .child(
                        row()
                            .child(btn("web-card-cancel", tr!(ctx = "web", "Cancel").into(), ButtonKind::Secondary, false, f_cancel, cx))
                            .child(btn("web-card-ok", tr!("Send again").into(), ButtonKind::Secondary, true, f_ok, cx)),
                    ),
            ),
        }
    }

    fn cold_view(&self, cx: &mut Context<Self>) -> gpui::Div {
        let address = self
            .url
            .as_ref()
            .map(WebUrl::host_label)
            .unwrap_or_else(|e| e.clone());
        let armed = self
            .armed
            .is_some_and(|t| t.elapsed() <= crate::web_session::ARM_FOR);
        let mut body = div().flex().flex_col().gap_3().child(
            div()
                .font_family(theme::MONO_FONT)
                .child(fit_identity(&address, IDENTITY_CHARS)),
        );
        match &self.page {
            Page::Unsupported(why) => {
                body = body
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(why.clone()),
                    )
                    .child(
                        div().flex().gap_2().child(
                            Workspace::button_kind(
                                "web-copy-address-card",
                                "",
                                tr!(ctx = "web", "Copy address"),
                                ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(|t, _, _, cx| t.copy_address(cx))),
                        ),
                    );
            }
            _ => {
                body = body
                    .child(
                        div()
                            .text_color(c(color::TEXT_SECONDARY))
                            .child(tr!("The page loads only when you press Load page.")),
                    )
                    .when(armed, |d| {
                        d.child(chrome::note(
                            tr!(
                                safety,
                                "PROD over HTTP: the login would travel unencrypted. Press Load page again to load it."
                            ),
                            color::PROD,
                        ))
                    })
                    .when(self.url.is_err(), |d| {
                        d.child(
                            Workspace::button_kind("web-edit", "", tr!("Edit session"), ButtonKind::Secondary)
                                .on_click(cx.listener(|t, _, _, cx| {
                                    cx.emit(WebTabEvent::EditSession(t.entry_id.clone()))
                                })),
                        )
                    })
                    .when(self.url.is_ok(), |d| {
                        d.child(
                            div().flex().gap_2().child(
                                Workspace::button_kind("web-load", "", tr!("Load page"), ButtonKind::Primary)
                                    .on_click(cx.listener(|t, _, window, cx| t.press_load(window, cx))),
                            ),
                        )
                    });
            }
        }
        chrome::card_frame(self.prod, self.name.clone(), body)
    }
}

impl Render for WebTab {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // S13: the page's background is the theme's surface, followed when the theme changes.
        if let Page::Live(l) = &self.page {
            let bg = c(color::SURFACE);
            if self.background != Some(bg) {
                l.0.view.set_background(bg, cx);
                self.background = Some(bg);
            }
        }
        let strip = self.strip(cx);
        let notes = self.notes_rows(cx);
        let card = self.cards.front().cloned().map(|k| self.card_view(&k, cx));
        // Linux X11 surfaces are separate GTK toplevels. Hide the page while a blocking card or workspace overlay is
        // shown so it cannot cover navigation decision UI or app menus.
        let has_card = card.is_some();
        #[cfg(target_os = "linux")]
        let show_native_view = !has_card && !self.native_view_suppressed;
        #[cfg(not(target_os = "linux"))]
        let show_native_view = !has_card;
        let page: gpui::AnyElement = match &self.page {
            Page::Live(l) => div()
                .size_full()
                .relative()
                .when(show_native_view, |d| d.child(l.0.view.clone()))
                .when_some(card, |d, card| {
                    d.child(
                        div()
                            .id("web-scrim")
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            // M6: the scrim takes the mouse; a click beside the card never reaches the page.
                            .occlude()
                            .bg(c(color::APP).opacity(0.85))
                            .child(card),
                    )
                })
                .into_any_element(),
            Page::Cold | Page::Unsupported(_) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(self.cold_view(cx))
                .into_any_element(),
        };
        div()
            .id("web-tab")
            .key_context("WebTab")
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::key_capture))
            .on_action(cx.listener(|t, _: &crate::FocusWebControls, window, cx| {
                t.focus_controls(window, cx)
            }))
            .on_action(cx.listener(|t, _: &crate::FocusNextControl, window, cx| {
                t.tab_action(false, window, cx)
            }))
            .on_action(cx.listener(|t, _: &crate::FocusPrevControl, window, cx| {
                t.tab_action(true, window, cx)
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(c(color::SURFACE))
            .text_color(c(color::TEXT))
            .font_weight(FontWeight::NORMAL)
            .child(strip)
            .children(notes)
            .child(div().flex_1().min_h_0().child(page))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// W2: the chords the page never sees are exactly this list, and each is a real binding on both key sets.
    #[test]
    fn reserved_chords_are_the_documented_list_and_all_bound() {
        assert_eq!(
            RESERVED,
            [
                "OpenPalette",
                "NewTab",
                "CloseTab",
                "NextTab",
                "PrevTab",
                "SelectTab1",
                "SelectTab2",
                "SelectTab3",
                "SelectTab4",
                "SelectTab5",
                "SelectTab6",
                "SelectTab7",
                "SelectTab8",
                "SelectTab9",
                "FocusWebControls",
            ]
        );
        for mac in [true, false] {
            let b = crate::key_bindings_for(mac);
            for a in RESERVED {
                let a = match *a {
                    "NewTab" if crate::edition::STORE => NEW_TAB_IN_STORE,
                    a => a,
                };
                assert!(
                    b.iter()
                        .any(|kb| kb.action().name().rsplit("::").next() == Some(a)),
                    "{a} has a binding (mac: {mac})"
                );
            }
        }
    }

    /// S12: a long identity keeps its end (the registrable part) and fits.
    #[test]
    fn a_long_identity_keeps_its_end() {
        assert_eq!(fit_identity("https://fw.example", 64), "https://fw.example");
        let long = format!("https://{}.corp.example", "a".repeat(240));
        let fit = fit_identity(&long, 64);
        assert_eq!(fit.chars().count(), 64);
        assert!(
            fit.starts_with('…') && fit.ends_with(".corp.example"),
            "{fit}"
        );
    }

    /// S16, W12: refused addresses and TLS failures in words of their own.
    #[test]
    fn refused_schemes_and_old_tls_say_what_they_are() {
        assert!(scheme_note("file").contains("file on this computer"));
        assert!(scheme_note("javascript").contains("as a page of its own"));
        assert!(scheme_note("ssh").contains("another program"));
        let tls = LoadError {
            domain: "NSURLErrorDomain".into(),
            code: -1200,
            text: "An SSL error has occurred".into(),
        };
        assert!(load_error_text(&tls, "https://fw").contains("TLS 1.0 or 1.1"));
        let refused = LoadError {
            domain: "NSURLErrorDomain".into(),
            code: -1004,
            text: "Could not connect to the server.".into(),
        };
        assert_eq!(
            load_error_text(&refused, "x"),
            "Could not connect to the server."
        );
    }

    /// M6: the card's Tab order and entry point.
    #[test]
    fn card_stops_and_entry() {
        use CardStop::*;
        let prompt = Card::Dialog {
            id: 1,
            kind: DialogKind::Prompt {
                default: String::new(),
            },
            text: String::new(),
            origin: String::new(),
        };
        assert_eq!(card_stops(&prompt, true), [Prompt, Cancel, Mute, Ok]);
        let alert = Card::Dialog {
            id: 1,
            kind: DialogKind::Alert,
            text: String::new(),
            origin: String::new(),
        };
        assert_eq!(card_stops(&alert, false), [Ok]);
    }

    use gpui::{Entity, KeyUpEvent, Keystroke, TestAppContext, VisualTestContext};

    fn entry(url: &str, env: Option<&str>) -> Entry {
        let mut e = Entry {
            id: "w1".into(),
            name: "core-web".into(),
            kind: myxterm_sessions::Kind::Web,
            user: Some("admin".into()),
            environment: env.map(str::to_string),
            ..Entry::default()
        };
        e.web.url = url.into();
        e
    }

    fn tab(cx: &mut TestAppContext, e: Entry) -> (Entity<WebTab>, &mut VisualTestContext) {
        cx.update(|cx| {
            cx.bind_keys(crate::key_bindings_for(cfg!(target_os = "macos")));
            crate::text_input::bind_keys(cx);
        });
        let (t, cx) = cx.add_window_view(|_, cx| WebTab::new(&e, true, cx));
        cx.simulate_resize(gpui::size(px(900.0), px(600.0)));
        cx.run_until_parked();
        (t, cx)
    }

    fn ev(t: &Entity<WebTab>, e: Event, cx: &mut VisualTestContext) {
        cx.update(|window, cx| t.update(cx, |t, cx| t.on_event(e, window, cx)));
        cx.run_until_parked();
    }

    /// The engine's state becomes `f(state)`, then one wake-up.
    fn engine(t: &Entity<WebTab>, cx: &mut VisualTestContext, f: impl FnOnce(&mut PageState)) {
        t.read_with(cx, |t, _| {
            f(&mut t.log.as_ref().expect("live").borrow_mut().state)
        });
        ev(t, Event::Changed, cx);
    }

    /// A page committed at `url` with `title`.
    fn commit(t: &Entity<WebTab>, url: &str, title: &str, cx: &mut VisualTestContext) {
        engine(t, cx, |s| {
            s.committed = Some(url.into());
            s.title = title.into();
            s.loading = false;
            s.commits += 1;
        });
    }

    fn answer(t: &Entity<WebTab>, ok: bool, cx: &mut VisualTestContext) {
        cx.update(|window, cx| t.update(cx, |t, cx| t.answer(ok, window, cx)));
        cx.run_until_parked();
    }

    fn log(t: &Entity<WebTab>, cx: &mut VisualTestContext) -> myxterm_webview::FakeLog {
        t.read_with(cx, |t, _| t.log.as_ref().expect("live").borrow().clone())
    }

    fn load(t: &Entity<WebTab>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| t.update(cx, |t, cx| t.press_load(window, cx)));
        cx.run_until_parked();
    }

    fn focus_page(t: &Entity<WebTab>, cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let h = match &t.read(cx).page {
                Page::Live(l) => l.0.view.focus_handle(cx),
                _ => panic!("live"),
            };
            window.focus(&h, cx);
        });
        cx.run_until_parked();
    }

    fn page_focused(t: &Entity<WebTab>, cx: &mut VisualTestContext) -> bool {
        cx.update(|window, cx| t.read(cx).page_has_focus(window, cx))
    }

    fn card_stop(t: &Entity<WebTab>, cx: &mut VisualTestContext) -> Option<CardStop> {
        cx.update(|window, cx| t.read(cx).focused_card_stop(window, cx))
    }

    fn strip_stop(t: &Entity<WebTab>, cx: &mut VisualTestContext) -> Option<StripStop> {
        cx.update(|window, cx| t.read(cx).focused_strip_stop(window))
    }

    /// Enter or Space pressed and released (GPUI clicks a focused button on key up).
    fn press(cx: &mut VisualTestContext, key: &'static str) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse(key).expect("key"),
        });
        cx.run_until_parked();
    }

    fn drawn(cx: &mut VisualTestContext, id: &'static str) -> Option<gpui::Bounds<gpui::Pixels>> {
        cx.simulate_mouse_move(gpui::point(px(1.0), px(1.0)), None, gpui::Modifiers::none());
        cx.debug_bounds(id)
    }

    /// W13: a tab starts cold; Load page loads the saved address once; the page is attached beneath GPUI.
    #[gpui::test]
    fn a_tab_is_cold_until_load_page(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30:8443/ui", Some("lab")));
        t.read_with(cx, |t, _| {
            assert!(!t.is_live() && t.log.is_none());
            assert_eq!(t.title(), "core-web");
            assert_eq!(t.host_label(), "https://192.0.2.30:8443");
        });
        load(&t, cx);
        assert!(t.read_with(cx, |t, _| t.is_live()));
        assert_eq!(log(&t, cx).loads, ["https://192.0.2.30:8443/ui"]);
        // W6: the strip follows the engine's committed origin, never the page's title.
        commit(
            &t,
            "https://192.0.2.30:8443/login",
            "Totally 192.0.2.99\u{202E}",
            cx,
        );
        t.read_with(cx, |t, _| {
            assert_eq!(t.host_label(), "https://192.0.2.30:8443");
            assert_eq!(t.title(), "core-web", "the tab label is the session's name");
            assert!(
                !t.title.contains('\u{202E}'),
                "invisible characters are dropped"
            );
            assert!(!t.state.loading);
        });
    }

    /// M4: what the strip shows is the engine's state when the tab looks, however many changes came before and
    /// whatever events were lost; Copy user and Reload read it again first.
    #[gpui::test]
    fn the_strip_shows_the_engines_state_not_old_events(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", Some("lab")));
        load(&t, cx);
        commit(&t, "https://192.0.2.30/form", "a", cx);
        // The engine moved on twice (another host, then a form post) with one wake-up only.
        t.read_with(cx, |t, _| {
            let mut l = t.log.as_ref().expect("live").borrow_mut();
            l.state.committed = Some("https://sso.example/login".into());
            l.state.commits += 1;
            l.state.committed = Some("https://192.0.2.30/saved".into());
            l.state.posted = true;
            l.state.commits += 1;
        });
        ev(&t, Event::Changed, cx);
        t.read_with(cx, |t, _| {
            assert_eq!(t.host_label(), "https://192.0.2.30");
            assert!(!t.off_host());
            assert!(t.state.posted);
        });
        // Reload on a posted page asks first.
        t.update_in(cx, |t, _, cx| t.reload(cx));
        assert!(matches!(
            t.read_with(cx, |t, _| t.cards().front().cloned()),
            Some(Card::Repost)
        ));
        answer(&t, false, cx);
        // Copy user reads the engine at the moment of the press: the page is on another host now, without an event.
        t.read_with(cx, |t, _| {
            t.log.as_ref().expect("live").borrow_mut().state.committed =
                Some("https://sso.example/".into());
        });
        let emitted = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = emitted.clone();
        let _sub = cx.update(|_, cx| {
            cx.subscribe(&t, move |_, e: &WebTabEvent, _| {
                if matches!(e, WebTabEvent::CopyUser(_)) {
                    seen.set(true);
                }
            })
        });
        t.update_in(cx, |t, _, cx| t.copy_user(cx));
        cx.run_until_parked();
        assert!(!emitted.get(), "no user name for another host");
        // A crash read from the state is a card; a new page clears it.
        engine(&t, cx, |s| s.crashed = true);
        assert!(matches!(
            t.read_with(cx, |t, _| t.cards().front().cloned()),
            Some(Card::Crashed)
        ));
        engine(&t, cx, |s| {
            s.crashed = false;
            s.commits += 1;
        });
        assert!(t.read_with(cx, |t, _| t.cards().is_empty()));
    }

    /// W13: a PROD session over HTTP takes two presses of Load page.
    #[gpui::test]
    fn prod_http_load_page_takes_two_presses(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("http://192.0.2.31/", Some("prod")));
        load(&t, cx);
        t.read_with(cx, |t, _| {
            assert!(!t.is_live() && t.armed.is_some(), "armed only")
        });
        load(&t, cx);
        assert!(t.read_with(cx, |t, _| t.is_live()));
        assert_eq!(log(&t, cx).loads, ["http://192.0.2.31/"]);
    }

    /// W5 and W7: another host is a card (Stay, Copy link, Open here); a JavaScript dialog and an HTTP sign-in are
    /// cards answered by us; a pop-up is a note; a cancelled load is no error.
    #[gpui::test]
    fn page_events_become_cards_and_notes(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", Some("lab")));
        load(&t, cx);
        let other = || {
            Event::Stopped(Stop::OtherHost {
                url: "https://sso.example/x".into(),
                host: "sso.example".into(),
            })
        };
        ev(&t, other(), cx);
        assert!(matches!(
            t.read_with(cx, |t, _| t.cards().front().cloned()),
            Some(Card::OtherHost { .. })
        ));
        answer(&t, false, cx);
        assert!(log(&t, cx).allowed.is_empty(), "Stay allows nothing");
        ev(&t, other(), cx);
        answer(&t, true, cx);
        let l = log(&t, cx);
        assert_eq!(l.allowed, ["sso.example"]);
        assert_eq!(
            l.loads.last().map(String::as_str),
            Some("https://sso.example/x")
        );

        ev(
            &t,
            Event::Dialog {
                id: 7,
                kind: DialogKind::Confirm,
                text: "Reboot?".into(),
                origin: "https://192.0.2.30".into(),
            },
            cx,
        );
        answer(&t, false, cx);
        assert_eq!(log(&t, cx).dialogs, [(7, DialogAnswer::Cancel)]);

        ev(
            &t,
            Event::Stopped(Stop::NewWindow {
                url: "https://192.0.2.30/help".into(),
                user: true,
            }),
            cx,
        );
        t.read_with(cx, |t, _| {
            assert!(t.notes().iter().any(|n| matches!(n, Note::Popup { .. })));
        });
        ev(
            &t,
            Event::Failed(LoadError {
                domain: "NSURLErrorDomain".into(),
                code: -999,
                text: "cancelled".into(),
            }),
            cx,
        );
        assert!(
            t.read_with(cx, |t, _| t.cards().is_empty()),
            "a cancelled load is no error"
        );
        ev(
            &t,
            Event::Failed(LoadError {
                domain: "NSURLErrorDomain".into(),
                code: -1004,
                text: "Could not connect".into(),
            }),
            cx,
        );
        assert!(matches!(
            t.read_with(cx, |t, _| t.cards().front().cloned()),
            Some(Card::Error { .. })
        ));
        let before = log(&t, cx).loads.len();
        answer(&t, true, cx);
        assert_eq!(
            log(&t, cx).loads.len(),
            before + 1,
            "Retry loads again, only when pressed"
        );
        ev(
            &t,
            Event::Download {
                name: "backup.cfg".into(),
            },
            cx,
        );
        assert!(t.read_with(cx, |t, _| {
            t.notes()
                .iter()
                .any(|n| matches!(n, Note::Text(s) if s.contains("backup.cfg")))
        }));
    }

    /// M5: the session's user name is offered only to the session's own host and port, and nothing typed for one
    /// sign-in is left in the field for the next.
    #[gpui::test]
    fn sign_in_offers_the_user_only_to_the_sessions_host(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", Some("lab")));
        load(&t, cx);
        let auth = |id, host: &str, port| Event::Auth {
            id,
            host: host.into(),
            port,
            realm: "switch".into(),
            https: true,
            retry: false,
        };
        ev(&t, auth(9, "192.0.2.30", 443), cx);
        t.read_with(cx, |t, cx| assert_eq!(t.auth_user.read(cx).text(), "admin"));
        answer(&t, true, cx);
        assert_eq!(log(&t, cx).auths.len(), 1);
        assert_eq!(log(&t, cx).auths[0].0, 9);
        t.read_with(cx, |t, cx| {
            assert_eq!(t.auth_user.read(cx).text(), "", "cleared")
        });
        // Same host, another port: no user offered.
        ev(&t, auth(10, "192.0.2.30", 8443), cx);
        t.read_with(cx, |t, cx| assert_eq!(t.auth_user.read(cx).text(), ""));
        answer(&t, false, cx);
        // A refused sign-in from another host is a note, never a card.
        ev(
            &t,
            Event::SignInRefused {
                host: "sso.example".into(),
                proxy: false,
            },
            cx,
        );
        t.read_with(cx, |t, _| {
            assert!(t.cards().is_empty());
            assert!(
                t.notes()
                    .iter()
                    .any(|n| matches!(n, Note::Text(s) if s.contains("sso.example")))
            );
        });
    }

    /// Bounded: at most MAX_CARDS wait; more dialogs are answered "cancel" at once, never left hanging. From the
    /// second dialog, "Stop dialogs from this page" answers them all and mutes the page (S8).
    #[gpui::test]
    fn extra_dialogs_are_cancelled_at_once(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", None));
        load(&t, cx);
        for id in 0..(MAX_CARDS as u64 + 3) {
            ev(
                &t,
                Event::Dialog {
                    id,
                    kind: DialogKind::Alert,
                    text: "x".into(),
                    origin: String::new(),
                },
                cx,
            );
        }
        assert_eq!(t.read_with(cx, |t, _| t.cards().len()), MAX_CARDS);
        assert_eq!(log(&t, cx).dialogs.len(), 3);
        assert!(
            log(&t, cx)
                .dialogs
                .iter()
                .all(|(_, a)| *a == DialogAnswer::Cancel)
        );
        assert!(
            drawn(cx, "web-card-mute").is_some(),
            "offered from the second dialog"
        );
        cx.update(|window, cx| t.update(cx, |t, cx| t.mute_dialogs(window, cx)));
        cx.run_until_parked();
        let l = log(&t, cx);
        assert!(l.muted);
        assert_eq!(l.dialogs.len(), MAX_CARDS + 3, "every one answered");
        assert!(t.read_with(cx, |t, _| t.cards().is_empty()));
        // Unloading (the cap) clears the rest; the engine's drop answers them.
        ev(
            &t,
            Event::Dialog {
                id: 99,
                kind: DialogKind::Alert,
                text: "x".into(),
                origin: String::new(),
            },
            cx,
        );
        t.update(cx, |t, cx| t.unload(cx));
        t.read_with(cx, |t, _| assert!(!t.is_live() && t.cards().is_empty()));
    }

    /// W3 (UI_SPEC §6): no page event moves the keyboard: loads, a redirect, a pop-up, a dialog, a download, a crash.
    #[gpui::test]
    fn a_file_input_gets_our_picker_and_its_answer_reaches_only_its_page(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://fw.example/", Some("PROD")));
        load(&t, cx);
        commit(&t, "https://fw.example/", "fw", cx);
        // Picked files go back to the same id.
        ev(
            &t,
            Event::Files {
                id: 7,
                multiple: true,
            },
            cx,
        );
        assert!(cx.did_prompt_for_paths(), "our picker, not the engine's");
        cx.simulate_path_prompt_response(|o| {
            assert!(o.files && !o.directories && o.multiple);
            assert!(
                o.prompt
                    .as_ref()
                    .is_some_and(|p| p.contains("PROD") && p.contains("fw.example")),
                "titled with the class and host: {:?}",
                o.prompt
            );
            Some(vec!["/tmp/a.cfg".into(), "/tmp/b.cfg".into()])
        });
        cx.run_until_parked();
        assert_eq!(
            log(&t, cx).files,
            vec![(7, vec!["/tmp/a.cfg".into(), "/tmp/b.cfg".into()])]
        );
        // Cancelled: an empty answer, still to that id.
        ev(
            &t,
            Event::Files {
                id: 8,
                multiple: false,
            },
            cx,
        );
        cx.simulate_path_prompt_response(|_| None);
        cx.run_until_parked();
        assert_eq!(log(&t, cx).files.last(), Some(&(8, Vec::new())));
        // The page is unloaded while the picker is open, then loaded again: the late answer reaches nothing.
        ev(
            &t,
            Event::Files {
                id: 9,
                multiple: false,
            },
            cx,
        );
        t.update(cx, |t, cx| t.unload(cx));
        load(&t, cx);
        cx.simulate_path_prompt_response(|_| Some(vec!["/tmp/late.cfg".into()]));
        cx.run_until_parked();
        assert!(log(&t, cx).files.is_empty(), "the new page got nothing");
    }

    #[gpui::test]
    fn no_page_event_moves_the_keyboard(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", None));
        load(&t, cx);
        focus_page(&t, cx);
        assert!(page_focused(&t, cx));
        commit(&t, "https://192.0.2.30/a", "a", cx);
        ev(
            &t,
            Event::Stopped(Stop::OtherHost {
                url: "https://sso.example/".into(),
                host: "sso.example".into(),
            }),
            cx,
        );
        ev(
            &t,
            Event::Stopped(Stop::NewWindow {
                url: "https://192.0.2.30/help".into(),
                user: true,
            }),
            cx,
        );
        ev(
            &t,
            Event::Dialog {
                id: 1,
                kind: DialogKind::Prompt {
                    default: "x".into(),
                },
                text: "name?".into(),
                origin: String::new(),
            },
            cx,
        );
        ev(
            &t,
            Event::Download {
                name: "a.cfg".into(),
            },
            cx,
        );
        engine(&t, cx, |s| s.crashed = true);
        assert!(page_focused(&t, cx), "the keyboard stayed in the page");
        assert_eq!(card_stop(&t, cx), None);
    }

    /// M6: F6 reaches the front card; Tab cycles through its controls and Enter acts only on the focused button.
    #[gpui::test]
    fn the_keyboard_reaches_cards_and_goes_back_to_the_page(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", None));
        load(&t, cx);
        ev(
            &t,
            Event::Stopped(Stop::OtherHost {
                url: "https://sso.example/x".into(),
                host: "sso.example".into(),
            }),
            cx,
        );
        focus_page(&t, cx);
        // A release in the card without a matching press there does nothing.
        cx.simulate_keystrokes("f6");
        cx.run_until_parked();
        assert_eq!(card_stop(&t, cx), Some(CardStop::Cancel));
        cx.simulate_keystrokes("tab");
        assert_eq!(card_stop(&t, cx), Some(CardStop::Extra));
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").expect("key"),
        });
        cx.run_until_parked();
        assert_eq!(
            t.read_with(cx, |t, _| t.cards().len()),
            1,
            "no unmatched click"
        );
        cx.simulate_keystrokes("tab");
        assert_eq!(card_stop(&t, cx), Some(CardStop::Ok));
        cx.simulate_keystrokes("tab");
        assert_eq!(
            card_stop(&t, cx),
            Some(CardStop::Cancel),
            "wraps inside the card"
        );
        press(cx, "enter");
        assert!(
            t.read_with(cx, |t, _| t.cards().is_empty()),
            "Cancel closes the card"
        );
        assert!(log(&t, cx).allowed.is_empty());
        assert!(page_focused(&t, cx), "back in the page");
    }

    /// M6: with no card, F6 reaches the strip; Tab walks it; F6 again is the page.
    #[gpui::test]
    fn the_keyboard_reaches_the_strip_and_back(cx: &mut TestAppContext) {
        let (t, cx) = tab(cx, entry("https://192.0.2.30/", None));
        load(&t, cx);
        focus_page(&t, cx);
        cx.simulate_keystrokes("f6");
        cx.run_until_parked();
        assert_eq!(strip_stop(&t, cx), Some(StripStop::Back));
        cx.simulate_keystrokes("tab tab tab");
        assert_eq!(strip_stop(&t, cx), Some(StripStop::CopyAddress));
        press(cx, "enter");
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()).as_deref(),
            Some("https://192.0.2.30/"),
            "Enter on the focused button"
        );
        let chord = if cfg!(target_os = "macos") {
            "cmd-l"
        } else {
            "ctrl-l"
        };
        cx.simulate_keystrokes(chord);
        cx.run_until_parked();
        assert!(page_focused(&t, cx), "{chord} goes back to the page");
    }

    /// M11: every card draws in dark, light and high contrast; a 250-character host keeps the strip's buttons in the
    /// window.
    #[gpui::test]
    fn cards_draw_in_every_theme_and_a_long_host_fits(cx: &mut TestAppContext) {
        let host = format!("{}.corp.example", "a".repeat(240));
        let (t, cx) = tab(cx, entry(&format!("https://{host}/"), Some("prod")));
        load(&t, cx);
        commit(&t, &format!("https://{host}/"), &"T".repeat(300), cx);
        let b = drawn(cx, "web-copy-user").expect("Copy user drawn");
        assert!(b.right() <= px(900.0), "inside the window: {b:?}");
        let events = [
            Event::Stopped(Stop::Downgrade {
                url: "http://x/".into(),
                host: host.clone(),
            }),
            Event::Auth {
                id: 1,
                host: host.clone(),
                port: 443,
                realm: "r".repeat(200),
                https: false,
                retry: true,
            },
            Event::Dialog {
                id: 2,
                kind: DialogKind::Prompt {
                    default: String::new(),
                },
                text: "q".repeat(500),
                origin: format!("https://{host}"),
            },
        ];
        for theme in [
            theme::Theme::Dark,
            theme::Theme::Light,
            theme::Theme::HighContrast,
        ] {
            theme::set_theme(theme);
            for e in events.clone() {
                ev(&t, e, cx);
                let card = drawn(cx, "web-card-cancel").or_else(|| drawn(cx, "web-card-stay"));
                assert!(
                    card.is_some_and(|b| b.right() <= px(900.0)),
                    "{theme:?}: {card:?}"
                );
                answer(&t, false, cx);
            }
        }
        theme::set_theme(theme::Theme::Dark);
    }
}
