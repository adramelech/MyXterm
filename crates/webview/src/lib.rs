//! Web sessions in a MyXterm tab (PROTO-008, issue #301; design `docs/design/WEB_SESSIONS_TAB.md`, binding review
//! `docs/design/fable/FABLE_WEB_TAB_301_2026-12-19.md`, W1–W16).
//!
//! The page is the system's own engine, shown through `gpui::NativeView` (composited beneath GPUI, so menus, the
//! palette, toasts and cards draw over it: W1). macOS has it; Windows has it behind the feature `windows-pages`;
//! elsewhere [`WebView::new`] answers [`Unsupported`] and the tab says so (W12). No other program is ever started.
//!
//! What the engine may do is decided here, not by the engine:
//! - every navigation goes through [`policy::decide`] (W5): `http`/`https` only, the session's host (any port) and
//!   `http → https`; another host, `https → http` and pop-ups are stopped and reported ([`Event::Stopped`]);
//! - a certificate the system doesn't trust is checked against the session's pin ([`Config::pins`],
//!   [`policy::trust`]): the pinned one loads, a first use or a changed one is cancelled and reported (W4);
//! - JavaScript dialogs, HTTP authentication and file choosers come to the tab as events and wait for its answer;
//!   the engine never shows a window of its own (W7). Camera, microphone and the like are denied;
//! - downloads are cancelled and reported (W11);
//! - storage is a non-persistent store per page (W8); no script message handler, no injected script (W9); the
//!   inspector, back/forward swipes and pinch zoom are off (W2, W13).
//!
//! Text from the page (titles, dialog messages, file names) is remote and untrusted: pass it through
//! [`policy::clean_text`] before showing it.

// Linux has no engine: there the WebView methods are stubs whose arguments go unused.
#![cfg_attr(not(any(target_os = "macos", windows)), allow(unused_variables))]
#![deny(unsafe_code)]

pub mod folder;
pub mod policy;
pub mod rules;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win_policy;
#[cfg(windows)]
#[allow(unsafe_code)]
mod win_trust;

use futures_channel::mpsc;
pub use policy::{LiveSet, MAX_LIVE, NavState, Origin, PinLookup, Stop, Trust};
pub use rules::Why;

/// Whether this build can show a web page in a tab.
pub const SUPPORTED: bool =
    cfg!(target_os = "macos") || cfg!(all(windows, feature = "windows-pages"));

/// How many page events wait for the tab at most. An event that needs an answer and finds the queue full is
/// answered "cancel" at once; the others are dropped (CLAUDE.md §4: bounded everything). What the strip shows is
/// never an event: it is [`PageState`], held by the engine and read by the tab on every [`Event::Changed`] (review
/// M4), so a dropped event can't leave the strip on a page the engine has left.
pub const EVENT_QUEUE: usize = 64;

/// What the engine's start took out of this program's environment (Windows): a local shell gets it back.
pub fn taken_from_the_environment() -> &'static [(std::ffi::OsString, std::ffi::OsString)] {
    #[cfg(windows)]
    {
        win::taken()
    }
    #[cfg(not(windows))]
    {
        &[]
    }
}

/// The number of the system's clipboard: another one means that its content changed. `None` where there is no engine.
pub fn clipboard_count() -> Option<u64> {
    #[cfg(target_os = "macos")]
    return Some(mac::clipboard_count());
    #[cfg(windows)]
    return Some(win_policy::clipboard_count());
    #[cfg(not(any(target_os = "macos", windows)))]
    None
}

/// Why a page can't be shown here (tab review W12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unsupported {
    /// No engine on this OS in this step (Windows, Linux).
    NoEngine,
    /// Windows: Microsoft's WebView2 runtime isn't on this computer. MyXterm never installs it.
    NoRuntime,
    /// Windows: the runtime lacks something MyXterm's rules need.
    TooOld,
    /// Windows: the runtime's library isn't signed by Microsoft, or can't be found to look.
    NotMicrosofts,
    /// Windows: the window is drawn without DirectComposition, in which pages live. `true`: a variable of the
    /// environment says so; else this Windows is too old for it.
    NoComposition(bool),
    /// Windows: a policy switches the runtime off.
    SwitchedOff,
    /// Windows: a policy would change MyXterm's rules for pages; the name of its value.
    Policy(String),
    /// The engine couldn't be started (macOS: WebKit missing, or not on the main thread).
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

    /// Windows: what the engine's number means. macOS brings its own words in `text`.
    pub fn why(&self) -> Option<Why> {
        (self.domain == rules::WINDOWS).then(|| Why::of(self.code))
    }
}

/// How the committed page's certificate was accepted (review S9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accepted {
    /// The system trusts it.
    System,
    /// The system doesn't; it matches the pin of this host:port.
    Pinned,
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
    /// For an `https` page: how its certificate was accepted, when known.
    pub trust: Option<Accepted>,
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
    /// The engine didn't start after all (Windows finds that out only on the way).
    NoEngine(Unsupported),
    /// A navigation the policy stopped.
    Stopped(Stop),
    /// A certificate the system doesn't trust, for the top-level host: the first-use card or the refusal. The
    /// load was cancelled. `der` is the leaf certificate; `reason` the system's words, or on Windows `why`.
    Certificate {
        host: String,
        port: u16,
        /// The address that was being loaded (to load again once the certificate is pinned).
        url: String,
        der: Vec<u8>,
        trust: Trust,
        reason: String,
        why: Option<Why>,
    },
    /// A part of the page from another host was blocked: its certificate isn't trusted (pins cover the session's
    /// host only).
    SubresourceCertificate {
        host: String,
    },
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
    /// The pin store for host:port (the tab's own scope). Called on the main thread when a certificate isn't
    /// system-trusted.
    pub pins: PinFn,
    /// Windows: where the engine's folders go, one per page and each gone with its page.
    pub folders: std::path::PathBuf,
    /// What is seen until a page draws.
    pub behind: [u8; 3],
}

/// The pin store's lookup for host:port.
pub type PinFn = Box<dyn Fn(&str, u16) -> PinLookup>;

/// One page in a tab. Not `Send`: it lives on the main thread with its window.
pub struct WebView {
    inner: Inner,
}

enum Inner {
    #[cfg(target_os = "macos")]
    Mac(mac::Page),
    #[cfg(windows)]
    Win(win::Page),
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
        #[cfg(windows)]
        {
            if !SUPPORTED {
                return Err(Unsupported::NoEngine);
            }
            let (tx, rx) = mpsc::channel(EVENT_QUEUE);
            let page = win::Page::new(config, tx)?;
            Ok((
                WebView {
                    inner: Inner::Win(page),
                },
                rx,
            ))
        }
        #[cfg(not(any(target_os = "macos", windows)))]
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
    ) -> Result<gpui::NativeView, Unsupported> {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.attach(window, cx).map_err(Unsupported::Failed),
            #[cfg(windows)]
            Inner::Win(p) => p.attach(window, cx),
            #[cfg(feature = "test-support")]
            Inner::Fake(_) => fake_attach(window, cx).map_err(Unsupported::Failed),
            #[allow(unreachable_patterns)]
            _ => Err(Unsupported::NoEngine),
        }
    }

    /// Loads `url` (an address the user asked for: the saved address, Retry, "Open here"); it passes the policy once.
    pub fn load(&self, url: &str) {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.load(url),
            #[cfg(windows)]
            Inner::Win(p) => p.load(url),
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
            #[cfg(windows)]
            Inner::Win(p) => p.allow_host(host),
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
            #[cfg(windows)]
            Inner::Win(p) => p.back(),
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
            #[cfg(windows)]
            Inner::Win(p) => p.forward(),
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
            #[cfg(windows)]
            Inner::Win(p) => p.reload(),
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
            #[cfg(windows)]
            Inner::Win(p) => p.stop(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow_mut().stops += 1,
            #[allow(unreachable_patterns)]
            _ => {}
        }
    }

    /// What the engine says the page is now (W6). Reading it lets the next change wake the tab again.
    pub fn state(&self) -> PageState {
        match &self.inner {
            #[cfg(target_os = "macos")]
            Inner::Mac(p) => p.state(),
            #[cfg(windows)]
            Inner::Win(p) => p.state(),
            #[cfg(feature = "test-support")]
            Inner::Fake(l) => l.borrow().state.clone(),
            #[allow(unreachable_patterns)]
            _ => PageState::default(),
        }
    }

    /// Windows: a policy of this computer chose the engine's version, not MyXterm. The strip says so.
    pub fn runtime_by_policy(&self) -> bool {
        match &self.inner {
            #[cfg(windows)]
            Inner::Win(p) => p.runtime_by_policy(),
            #[allow(unreachable_patterns)]
            _ => false,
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
            #[cfg(windows)]
            Inner::Win(p) => p.mute_dialogs(),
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
            #[cfg(windows)]
            Inner::Win(p) => Some(p.probe(menu_ids)),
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
            #[cfg(windows)]
            Inner::Win(p) => p.answer_dialog(id, answer),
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
            #[cfg(windows)]
            Inner::Win(p) => p.answer_auth(id, answer),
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
            #[cfg(windows)]
            Inner::Win(p) => p.answer_files(id, files),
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
