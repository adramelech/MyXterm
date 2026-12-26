//! The drop-down terminal (TERM-101): a key that works while another program is in front shows a terminal at the top of
//! the screen, the same key hides it.
//!
//! This crate has what needs no user interface:
//!
//! - the decisions, plain data and tested: what a press does ([`press`]), where the window goes ([`drop_rect`],
//!   [`screen_at`]), which keys may be taken from every other program ([`unfit`]), which presses are a held key
//!   ([`Held`]);
//! - the OS calls GPUI has none for, all `unsafe` of the feature: [`register`] a global key, [`pointer_area`],
//!   [`show`] and [`hide`] a window that keeps its content.
//!
//! Per system:
//!
//! - macOS: Carbon's `RegisterEventHotKey`, which needs no Accessibility permission and sees no other key. The window is
//!   a non-activating panel: it takes the keyboard without bringing MyXterm forward, so the program that was in front
//!   gets the keyboard back by itself.
//! - Windows: `RegisterHotKey` on a thread of its own. Not verified by hand.
//! - Linux with X11: a passive key grab on a connection of its own. Windows can't be hidden here ([`HIDES`] is false):
//!   the app closes the window and keeps its tabs. Not verified by hand.
//! - Linux with Wayland: no program may take a key for itself ([`Support::Wayland`]). The desktop's own shortcut can
//!   start `myxterm --drop-terminal`.
//!
//! Nothing here polls: a press arrives as an event, and a hidden window gets no frames.

#![deny(unsafe_code)]

mod codes;
mod place;
mod rules;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "mac.rs"]
mod imp;
#[cfg(windows)]
#[allow(unsafe_code)]
#[path = "win.rs"]
mod imp;
#[cfg(target_os = "linux")]
#[path = "x11.rs"]
mod imp;
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
#[path = "none.rs"]
mod imp;

pub use myxterm_keymap::Chord;
pub use place::{HEIGHTS, Rect, Step, WIDTHS, Window, drop_rect, press, screen_at, share_of};
pub use rules::{Held, Unfit, unfit};

/// Whether this desktop lets a program take a key for itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Key,
    /// A Wayland session: only the desktop's own settings can bind a key.
    Wayland,
    /// No desktop this crate knows.
    Nothing,
}

/// Why a key could not be registered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Another program holds it.
    Taken,
    /// The system itself uses it.
    System,
    /// The keyboard has no such key.
    NoKey,
    /// Anything else, in the system's words.
    Other(String),
}

/// What a press calls. It may run on any thread and must only pass the word on.
pub type OnPress = Box<dyn Fn() + Send + 'static>;

/// A registered key; dropping it gives the key back to the system.
pub struct HotKey {
    _key: imp::HotKey,
}

/// Whether a key can be registered here.
pub fn support() -> Support {
    imp::support()
}

/// Takes `chord` from every other program until the [`HotKey`] is dropped. Call it on the UI thread.
pub fn register(chord: &Chord, on_press: OnPress) -> Result<HotKey, Fault> {
    imp::register(chord, on_press).map(|key| HotKey { _key: key })
}

/// A window of this process, for [`show`] and [`hide`]. Only valid while the window exists: take it from the window
/// right before the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle(isize);

impl Handle {
    /// `None` for a window of a system without [`show`] (and for a test's window).
    pub fn of(window: &impl raw_window_handle::HasWindowHandle) -> Option<Handle> {
        imp::handle(window.window_handle().ok()?.as_raw()).map(Handle)
    }
}

/// Whether [`hide`] works here. Where it doesn't, the app closes the window and keeps its tabs; [`show`] then only moves
/// the window (X11) or isn't there at all ([`Handle::of`] is `None`).
pub const HIDES: bool = cfg!(any(target_os = "macos", windows));

/// The free area (without the menu bar, the Dock or the taskbar) of the screen the pointer is on, in the system's own
/// units: points on macOS, pixels elsewhere. `y` grows downwards. `None` when the system can't tell.
pub fn pointer_area() -> Option<Rect> {
    imp::pointer_area()
}

/// Puts the window at `at` (as [`pointer_area`] counts), above other programs' windows, and gives it the keyboard.
/// The system tells the app about each of these at once, so no app state may be borrowed. UI thread only.
pub fn show(window: Handle, at: Rect) {
    imp::show(window.0, at)
}

/// Takes the window off the screen; it keeps its content and gets no frames. If it has the keyboard, the program that
/// had it before [`show`] gets it back. As for [`show`]: nothing borrowed, UI thread only.
pub fn hide(window: Handle) {
    imp::hide(window.0)
}

/// Whether the window is on the screen: the system's answer, which also knows a program hidden as a whole.
pub fn visible(window: Handle) -> bool {
    imp::visible(window.0)
}
