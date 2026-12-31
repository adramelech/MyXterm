//! The icon in the menu bar (macOS), the notification area (Windows) or the panel (Linux) (APP-107), and hiding a window
//! on Windows, which GPUI has no call for.
//!
//! The icon only passes on what the user chose ([`Told`]); what happens is the app's business. The app hides its windows
//! only while the icon is there ([`Told::Here`]), so MyXterm never runs without anything to be seen of it.
//!
//! Per system:
//!
//! - macOS: an `NSStatusItem` with a menu, on the main thread.
//! - Windows: `Shell_NotifyIcon` on a thread of its own with a window that is never shown. The icon comes back by itself
//!   when Explorer starts again.
//! - Linux: StatusNotifierItem over D-Bus (`ksni`). KDE, Xfce, Cinnamon and others show such icons; GNOME needs an
//!   extension, and says so by nobody taking the icon.
//!
//! Nothing here polls: every thread waits for the system.

#![deny(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
#[path = "mac.rs"]
mod imp;
#[cfg(windows)]
#[allow(unsafe_code)]
#[path = "win.rs"]
mod imp;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod imp;
#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
#[path = "none.rs"]
mod imp;

/// A row of the icon's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Show,
    Hide,
    Lock,
    Quit,
}

impl Row {
    pub const ALL: [Row; 4] = [Row::Show, Row::Hide, Row::Lock, Row::Quit];

    /// Whether a line stands before it.
    pub fn starts_group(self) -> bool {
        matches!(self, Row::Lock | Row::Quit)
    }

    fn id(self) -> isize {
        // Not 0: Windows says 0 when nothing was chosen.
        match self {
            Row::Show => 1,
            Row::Hide => 2,
            Row::Lock => 3,
            Row::Quit => 4,
        }
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    fn of(id: isize) -> Option<Row> {
        Row::ALL.into_iter().find(|r| r.id() == id)
    }
}

/// What the icon tells the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    Chosen(Row),
    /// The icon itself was clicked, where that doesn't open the menu (Windows, Linux).
    Pressed,
    /// The system shows the icon, or doesn't (any more).
    Here(bool),
}

/// The words, in the user's language, and the picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    pub show: String,
    pub hide: String,
    /// `None`: the app can't be locked here.
    pub lock: Option<String>,
    pub quit: String,
    /// Shown when the pointer rests on the icon.
    pub tip: String,
    /// Linux: width, height and ARGB bytes, for a program that isn't installed (its icon has no name there).
    pub picture: Option<(i32, i32, Vec<u8>)>,
}

impl Look {
    fn text(&self, row: Row) -> Option<&str> {
        match row {
            Row::Show => Some(&self.show),
            Row::Hide => Some(&self.hide),
            Row::Lock => self.lock.as_deref(),
            Row::Quit => Some(&self.quit),
        }
    }

    /// The rows it has, in order.
    fn rows(&self) -> impl Iterator<Item = (Row, &str)> {
        Row::ALL
            .into_iter()
            .filter_map(|r| self.text(r).map(|t| (r, t)))
    }
}

/// Called from any thread; it must only pass the word on.
pub type OnTold = Arc<dyn Fn(Told) + Send + Sync + 'static>;

/// The icon; dropping it takes it away.
pub struct Icon {
    _it: imp::Icon,
}

impl Icon {
    /// Asks the system for the icon; [`Told::Here`] says whether it came. UI thread only.
    pub fn put(look: Look, on: OnTold) -> Result<Icon, String> {
        imp::Icon::put(look, on).map(|_it| Icon { _it })
    }
}

/// What a click on the icon does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Show,
    Hide,
}

/// The click itself takes the keyboard from the window, so one that had it this short a time ago was in front.
const CLICK_TOOK_IT: Duration = Duration::from_millis(600);

/// A click hides what is in front and brings back everything else, also a window that only stands behind others.
pub fn pressed(hidden: bool, in_front: bool, lost: Option<Duration>) -> Step {
    if !hidden && (in_front || lost.is_some_and(|t| t <= CLICK_TOOK_IT)) {
        Step::Hide
    } else {
        Step::Show
    }
}

/// Whether [`hide`] and [`show`] do anything here. macOS hides the whole program; on Linux windows are minimized, since
/// Wayland has no way to hide one.
pub const HIDES_WINDOWS: bool = cfg!(windows);

/// A window of this process. Only valid while the window exists: take it right before the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Handle(isize);

impl Handle {
    pub fn of(window: &impl raw_window_handle::HasWindowHandle) -> Option<Handle> {
        match window.window_handle().ok()?.as_raw() {
            raw_window_handle::RawWindowHandle::Win32(h) => Some(Handle(h.hwnd.get())),
            _ => None,
        }
    }
}

/// Takes the window off the screen and the taskbar; its content and its size stay. The system calls back into the app at
/// once, so nothing may be borrowed. UI thread only.
pub fn hide(window: Handle) {
    imp::hide(window.0)
}

/// Brings it back as it was; `front`: with the keyboard. As for [`hide`].
pub fn show(window: Handle, front: bool) {
    imp::show(window.0, front)
}

/// Brings a hidden program back and in front, with the windows it had. Only macOS hides programs. UI thread only.
pub fn show_program() {
    imp::show_program()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_hides_only_what_is_in_front() {
        let ms = |n| Some(Duration::from_millis(n));
        assert_eq!(pressed(false, true, None), Step::Hide);
        // The click took the keyboard away a moment ago.
        assert_eq!(pressed(false, false, ms(80)), Step::Hide);
        // Behind another program's window, or minimized: it comes forward.
        assert_eq!(pressed(false, false, ms(5000)), Step::Show);
        assert_eq!(pressed(false, false, None), Step::Show);
        // Hidden: always back, however short ago.
        assert_eq!(pressed(true, false, ms(80)), Step::Show);
        assert_eq!(pressed(true, true, None), Step::Show);
    }

    #[test]
    fn the_menu_has_only_rows_with_words() {
        let mut look = Look {
            show: "Show".into(),
            hide: "Hide".into(),
            lock: None,
            quit: "Quit".into(),
            tip: "MyXterm".into(),
            picture: None,
        };
        let rows = |l: &Look| l.rows().map(|(r, _)| r).collect::<Vec<_>>();
        assert_eq!(rows(&look), [Row::Show, Row::Hide, Row::Quit]);
        look.lock = Some("Lock".into());
        assert_eq!(rows(&look), Row::ALL);
        for r in Row::ALL {
            assert_eq!(Row::of(r.id()), Some(r));
        }
        assert_eq!(Row::of(0), None, "nothing chosen");
    }
}
