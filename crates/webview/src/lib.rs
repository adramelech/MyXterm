//! Web sessions in a MyXterm tab (PROTO-008, issue #301; design `docs/design/WEB_SESSIONS_TAB.md`, binding review
//! `docs/design/fable/FABLE_WEB_TAB_301_2026-12-19.md`, W1–W16).
//!
//! The page is the system's own engine, shown through `gpui::NativeView` (composited beneath GPUI on macOS; an X11
//! GTK surface is hidden while a blocking card is shown). macOS, Windows, and Linux X11 are supported; [`WebView::new`] answers
//! [`Unsupported`] elsewhere and the tab says so (W12). No other program is ever started.
//!
//! What the engine may do is decided here, not by the engine:
//! - every navigation goes through [`policy::decide`] (W5): `http`/`https` only, the session's host (any port) and
//!   `http → https`; another host, `https → http` and pop-ups are stopped and reported ([`Event::Stopped`]);
//! - HTTPS connections remain encrypted, but the embedded browser does not validate server certificates;
//! - JavaScript dialogs, HTTP authentication and file choosers come to the tab as events and wait for its answer;
//!   the engine never shows a window of its own (W7). Camera, microphone and the like are denied;
//! - downloads are cancelled and reported (W11);
//! - browser data is isolated per page; Windows uses a temporary disk-backed WebView2 profile directory removed on
//!   close (best effort; a crash can leave it behind); a narrowly scoped password-form monitor runs on Linux X11 and
//!   Windows, without a general script-message handler; the inspector, back/forward swipes and pinch zoom are off.
//!
//! Text from the page (titles, dialog messages, file names) is remote and untrusted: pass it through
//! [`policy::clean_text`] before showing it.

// Platforms without an engine have stubs whose arguments go unused.
#![cfg_attr(
    not(any(target_os = "macos", target_os = "linux", target_os = "windows")),
    allow(unused_variables)
)]
#![deny(unsafe_code)]

pub mod policy;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "windows")]
#[allow(unsafe_code)]
mod windows;

use futures_channel::mpsc;
pub use policy::{LiveSet, MAX_LIVE, NavState, Origin, Stop};
use zeroize::{Zeroize, Zeroizing};

const FORM_BRIDGE_PREFIX: &str = "MYXTERM_FORM_V1:";
const FORM_BRIDGE_MAX: usize = 4096;

/// Credentials reported by the top-frame monitor for a same-origin login form. The password is zeroized on drop and redacted from
/// Debug, even when the event is logged while debugging a web tab.
#[derive(Clone, PartialEq, Eq)]
pub struct FormCredentials {
    pub origin: String,
    pub username: String,
    password: Zeroizing<String>,
}

impl FormCredentials {
    pub fn password(&self) -> &str {
        self.password.as_str()
    }

    fn parse_bridge(message: &mut String, page_url: &str) -> Option<Self> {
        #[derive(serde::Deserialize)]
        struct Payload {
            origin: String,
            username: String,
            password: String,
        }
        let result = (|| {
            if message.len() > FORM_BRIDGE_MAX {
                return None;
            }
            let payload = message.strip_prefix(FORM_BRIDGE_PREFIX)?;
            let Payload {
                origin,
                username,
                password,
            } = serde_json::from_str(payload).ok()?;
            let password = Zeroizing::new(password);
            let page_origin = Origin::of(page_url)?;
            if origin != page_origin.label()
                || username.len() > 256
                || password.is_empty()
                || password.len() > 1024
                || username.chars().any(char::is_control)
                || password.chars().any(char::is_control)
            {
                return None;
            }
            Some(Self {
                origin: page_origin.label(),
                username,
                password,
            })
        })();
        message.zeroize();
        result
    }
}

impl std::fmt::Debug for FormCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FormCredentials")
            .field("origin", &self.origin)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Injected only into the top-level document. It reports a real user-submitted form only when its action stays on
/// the current origin and it contains one enabled password field. It never prevents or submits the form.
pub const FORM_MONITOR_SCRIPT: &str = r#"(()=>{if(window!==window.top||window.__myxtermFormMonitorV1)return;window.__myxtermFormMonitorV1=true;document.addEventListener('submit',e=>{if(!e.isTrusted)return;const f=e.target;if(!(f instanceof HTMLFormElement))return;try{const a=new URL(f.action||location.href,location.href);if(a.origin!==location.origin)return;const ps=[...f.querySelectorAll('input[type=password]:not(:disabled)')];if(ps.length!==1||!ps[0].value)return;const u=f.querySelector('input[autocomplete=username],input[type=email],input[type=text]:not(:disabled)');const message='MYXTERM_FORM_V1:'+JSON.stringify({origin:location.origin,username:u?u.value:'',password:ps[0].value});const webview=window.chrome?.webview;if(webview){webview.postMessage(message);return;}const bridge=window.webkit?.messageHandlers?.myxtermForm;if(bridge){bridge.postMessage(message);return;}alert(message);}catch(_){}},true)})()"#;

/// Whether this build has an engine for web pages (Linux requires an X11 session).
pub const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "linux",
    target_os = "windows"
));

/// How many page events wait for the tab at most. An event that needs an answer and finds the queue full is
/// answered "cancel" at once; the others are dropped (CLAUDE.md §4: bounded everything). What the strip shows is
/// never an event: it is [`PageState`], held by the engine and read by the tab on every [`Event::Changed`] (review
/// M4), so a dropped event can't leave the strip on a page the engine has left.
pub const EVENT_QUEUE: usize = 64;

/// Why a page can't be shown here (tab review W12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// No engine on this OS or display backend (currently Linux Wayland).
    NoEngine,
    /// The engine couldn't be started (WebKit/GTK or WebView2 unavailable, or not on the main thread).
    Failed(String),
}

/// What the page was told to do, and by whom (for the strip and the cards).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt { default: String },
}

/// The answer to a JavaScript dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAnswer {
    /// OK (alert, confirm) or the text typed (prompt).
    Ok(String),
    Cancel,
}

/// Why a load failed (the error the engine reported).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    pub domain: String,
    pub code: i64,
    pub text: String,
}

impl LoadError {
    /// The load was cancelled (by our own policy, a new load, or Stop): not an error to show.
    pub fn cancelled(&self) -> bool {
        (self.domain == "NSURLErrorDomain" && self.code == -999)
            || (self.domain == "WebKitErrorDomain" && self.code == 102)
    }
}

/// What the engine says the page is now (W6). The tab reads it on every [`Event::Changed`] and before any act that
/// depends on it (Copy user, Reload, Retry, the sign-in card's prefill).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageState {
    /// The engine's committed top-level address (never a requested or provisional one).
    pub committed: Option<String>,
    /// The committed page came from a form submission (a reload would send it again).
    pub posted: bool,
    pub loading: bool,
    /// The page's content process ended, or a callback failed. Nothing reloads by itself (W13).
    pub crashed: bool,
    /// The page's own `<title>` (remote text).
    pub title: String,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// Top-level commits so far: a new page (a reload included) has a new number.
    pub commits: u64,
}

/// What a test learns about the real view's defences (context menu, link previews).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    /// The identifiers of the menu items the context menu kept.
    pub menu_kept: Vec<String>,
    pub link_preview: bool,
    pub force_click_recognizers: usize,
}

/// Something the tab must show or answer. Text fields are remote and untrusted unless said otherwise.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The page's state changed: read [`WebView::state`]. At most one waits at a time.
    Changed,
    Failed(LoadError),
    /// A navigation the policy stopped.
    Stopped(Stop),
    /// A JavaScript alert, confirm or prompt; the page waits for [`WebView::answer_dialog`]. `origin`: the frame that
    /// asked, `scheme://host[:port]` (review S7).
    Dialog {
        id: u64,
        kind: DialogKind,
        text: String,
        origin: String,
    },
    /// HTTP authentication (Basic, Digest, NTLM) for the top-level page's own host and port; the page waits for
    /// [`WebView::answer_auth`]. `retry`: the last answer was refused.
    Auth {
        id: u64,
        host: String,
        port: u16,
        realm: String,
        https: bool,
        retry: bool,
    },
    /// A sign-in another host (a frame, an image) or a proxy asked for: cancelled, never a card (review M5).
    SignInRefused {
        host: String,
        proxy: bool,
    },
    /// A file input asked for files; the page waits for [`WebView::answer_files`].
    Files {
        id: u64,
        multiple: bool,
    },
    /// A submitted same-origin login form, offered for explicit saving by the tab.
    FormSubmitted(FormCredentials),
    /// A download was refused (W11: not in this step); `name` is the server's suggested file name.
    Download {
        name: String,
    },
    /// Something the page asked for and was refused: a client certificate, camera or microphone.
    Denied(Denied),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    ClientCertificate,
    Camera,
    Microphone,
    /// Another kind of HTTP authentication (Negotiate/Kerberos).
    Negotiate,
}

/// What the tab gives the page.
pub struct Config {
    /// The saved address; loaded by [`WebView::load`] only.
    pub home: Origin,
}

/// One page in a tab. Not `Send`: it lives on the main thread with its window.
pub struct WebView {
    inner: Inner,
}

enum Inner {
    #[cfg(target_os = "macos")]
    Mac(mac::Page),
    #[cfg(target_os = "linux")]
    Linux(linux::Page),
    #[cfg(target_os = "windows")]
    Windows(windows::Page),
    #[cfg(feature = "test-support")]
    Fake(std::rc::Rc<std::cell::RefCell<FakeLog>>),
}

/// What a test page was asked to do.
#[cfg(feature = "test-support")]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FakeLog {
    pub loads: Vec<String>,
    pub back: usize,
    pub forward: usize,
    pub reloads: usize,
    pub stops: usize,
    pub dialogs: Vec<(u64, DialogAnswer)>,
    /// Answers to authentication: the user name and whether a password was given (never the password).
    pub auths: Vec<(u64, Option<(String, bool)>)>,
    pub files: Vec<(u64, Vec<std::path::PathBuf>)>,
    pub allowed: Vec<String>,
    pub muted: bool,
    /// What [`WebView::state`] answers (a test sets it, then sends [`Event::Changed`]).
    pub state: PageState,
}

impl WebView {
    /// Starts a page (no load yet). On the main thread only. Its events come on the returned receiver.
    pub fn new(config: Config) -> Result<(WebView, mpsc::Receiver<Event>), Unsupported> {
        #[cfg(target_os = "macos")]
        {
            let (tx, rx) = mpsc::channel(EVENT_QUEUE);
            let page = mac::Page::new(config, tx).map_err(Unsupported::Failed)?;
            Ok((
                WebView {
                    inner: Inner::Mac(page),
                },
                rx,
            ))
        }
        #[cfg(target_os = "linux")]
        {
            let (tx, rx) = mpsc::channel(EVENT_QUEUE);
            let page = linux::Page::new(config, tx).map_err(Unsupported::Failed)?;
            Ok((
                WebView {
                    inner: Inner::Linux(page),
                },
                rx,
            ))
        }
        #[cfg(target_os = "windows")]
        {
            let (tx, rx) = mpsc::channel(EVENT_QUEUE);
            let page = windows::Page::new(config, tx).map_err(Unsupported::Failed)?;
            Ok((
                WebView {
                    inner: Inner::Windows(page),
                },
                rx,
            ))
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            let _ = config;
            Err(Unsupported::NoEngine)
        }
    }

    /// A page with no engine for behavioural tests: it records what it is asked to do.
    #[cfg(feature = "test-support")]
    pub fn fake() -> (WebView, std::rc::Rc<std::cell::RefCell<FakeLog>>) {
        let log = std::rc::Rc::new(std::cell::RefCell::new(FakeLog::default()));
        (
            WebView {
                inner: Inner::Fake(log.clone()),
            },
            log,
        )
    }

    /// Shows the page in `window` through a GPUI native view. Once per page.
    pub fn attach(
        &self,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> Result<gpui::NativeView, String> {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.attach(window, cx),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.attach(window, cx),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.attach(window, cx),
            #[cfg(feature = "test-support")]
            Inner::Fake(_) => fake_attach(window, cx),
            #[allow(unreachable_patterns)]
            _ => Err("no web engine".to_string()),
        }
    }

    /// Loads `url` (an address the user asked for: the saved address, Retry, "Open here"); it passes the policy once.
    pub fn load(&self, url: &str) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.load(url),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.load(url),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.load(url),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().loads.push(url.to_string()),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// Lets the page show `host` in this tab from now on (after "Open here").
    pub fn allow_host(&self, host: &str) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.allow_host(host),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.allow_host(host),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.allow_host(host),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().allowed.push(host.to_string()),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    pub fn back(&self) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.back(),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.back(),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.back(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().back += 1,
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    pub fn forward(&self) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.forward(),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.forward(),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.forward(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().forward += 1,
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    pub fn reload(&self) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.reload(),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.reload(),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.reload(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().reloads += 1,
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    pub fn stop(&self) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.stop(),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.stop(),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.stop(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().stops += 1,
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// Fills a visible login form in the top-level page after the user explicitly asks. It never submits the form.
    pub fn fill_login(&self, username: Option<&str>, password: &str) {
        match &self.inner {
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.fill_login(username, password),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.fill_login(username, password),
            // Form password support is currently enabled on Linux X11 and Windows WebView2.
            #[cfg(target_os = "macos")]
            Inner::Mac(_) => {}
            #[cfg(feature = "test-support")]
            Inner::Fake(_) => {}
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// What the engine says the page is now (W6). Reading it lets the next change wake the tab again.
    pub fn state(&self) -> PageState {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.state(),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.state(),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.state(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow().state.clone(),
            #[allow(unreachable_patterns)]
            _ => PageState::default(),
        }
    }

    /// The engine's committed top-level address, if any (W6: never the requested one).
    pub fn committed_url(&self) -> Option<String> {
        self.state().committed
    }

    /// "Stop dialogs from this page": JavaScript dialogs are answered "cancel" until the next page (review S8).
    pub fn mute_dialogs(&self) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.mute_dialogs(),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.mute_dialogs(),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.mute_dialogs(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().muted = true,
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// For tests of the real view: the context menu's trimming of items with these identifiers, and whether link
    /// previews are off. `None` without the real engine.
    #[doc(hidden)]
    pub fn probe(&self, menu_ids: &[&str]) -> Option<Probe> {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => Some(p.probe(menu_ids)),
            #[cfg(target_os = "linux")]
            Inner::Linux(_) => {
                let _ = menu_ids;
                None
            }
            #[cfg(target_os = "windows")]
            Inner::Windows(_) => {
                let _ = menu_ids;
                None
            }
            #[allow(unreachable_patterns)]
            _ => {
                let _ = menu_ids;
                None
            }
        }
    }

    pub fn answer_dialog(&self, id: u64, answer: DialogAnswer) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.answer_dialog(id, answer),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.answer_dialog(id, answer),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.answer_dialog(id, answer),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().dialogs.push((id, answer)),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// The user's answer to HTTP authentication, or `None` (Cancel). Never kept: the engine is told not to store it.
    pub fn answer_auth(&self, id: u64, answer: Option<(&str, &str)>) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.answer_auth(id, answer),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.answer_auth(id, answer),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.answer_auth(id, answer),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l
                .borrow_mut()
                .auths
                .push((id, answer.map(|(u, p)| (u.to_string(), !p.is_empty())))),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// The files the user picked for a file input (empty: cancelled).
    pub fn answer_files(&self, id: u64, files: Vec<std::path::PathBuf>) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.answer_files(id, files),
            #[cfg(target_os = "linux")]
            Inner::Linux(p) => p.answer_files(id, files),
            #[cfg(target_os = "windows")]
            Inner::Windows(p) => p.answer_files(id, files),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().files.push((id, files)),
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }
}

#[cfg(feature = "test-support")]
#[allow(unsafe_code)]
fn fake_attach(window: &mut gpui::Window, cx: &mut gpui::App) -> Result<gpui::NativeView, String> {
    // SAFETY: only GPUI's test platform is given this view, and it counts the view as attached without ever reading
    // the pointer (gpui/src/platform/test/window.rs, `attach_native_view`). A real platform refuses nothing here, so
    // this function exists only with the `test-support` feature, which release builds never enable.
    unsafe { gpui::NativeView::new(std::ptr::NonNull::dangling(), window, cx) }
        .map_err(|e| e.to_string())
}
