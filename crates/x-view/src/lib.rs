//! MyXterm's side of its own X server that has no screen (SSH-018, macOS, experimental).
//!
//! The server draws into memory. This crate is its one trusted client: it is the window manager, it copies what changed
//! into a [`Framebuffer`] and it makes the key presses and mouse movements. The tab draws that framebuffer as it draws a
//! VNC desktop.
//!
//! ```text
//! remote program → SSH channel → caged server (memory) → damage → View::framebuffer → tab
//! tab → View::input → XTEST (this client only) → caged server → remote program
//! ```
//!
//! **Windows.** There is no title bar and no overlapping: a normal window fills the tab, a window of fixed size and a
//! dialog stand in its middle, menus stay where the program puts them. The tab lists the windows and brings one to the front.
//!
//! **Cost.** One thread that sleeps until something happens. Nothing is copied while the tab is hidden.
//!
//! **A hostile server or program.** The server's bytes go through `guard.rs`, which cuts it off when it breaks a rule or
//! doesn't answer in time. The tab only reads finished copies and never waits for the server. What a program can cause is
//! bounded ([`WINDOWS`], [`TITLE`], [`CLIP`], the framebuffer's own limits) and taken together before it costs anything.
//!
//! **Clipboard.** Nothing moves by itself: [`View::paste`] and [`copy()`] are called on a key press in the tab.
//!
//! **Where.** Only the macOS app uses it. It is built on Linux too, where its tests with a stand-in server run. On Windows,
//! where the remote windows are windows of the system, the crate is empty.
#![cfg(unix)]

mod copy;
mod guard;
#[cfg(test)]
mod hostile_tests;
mod keys;
mod place;
mod view;

pub use copy::copy;
pub use myxterm_remote_display::Framebuffer;
pub use place::{Hints, place};
pub use view::{Notice, View};

/// Windows shown at most. More of them wait until one has gone.
pub const WINDOWS: usize = 64;
/// Characters of a window title that are kept.
pub const TITLE: usize = 120;
/// The largest picture. The server is started with it and holds only the part in use.
pub const MAX: (u16, u16) = (5120, 2880);
/// The smallest: programs do odd things in a smaller screen.
pub const MIN: (u16, u16) = (320, 200);

/// Pixels of one answer of the server: 4 MB.
pub(crate) const BAND: u32 = 1 << 20;
/// Bytes of text that one paste or one copy moves at most.
pub const CLIP: usize = 1 << 20;

/// One window as the tab lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u32,
    /// What the program says about itself: harmless text, never proof of anything.
    pub title: String,
    pub front: bool,
}

/// Text of a remote program for a label: one line, no control or direction characters, cut to [`TITLE`].
pub(crate) fn title(raw: &[u8]) -> String {
    let raw = &raw[..raw.len().min(TITLE * 4)];
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{61c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
    };
    let text = String::from_utf8_lossy(raw);
    let text: String = text.chars().filter(|c| !hidden(*c)).take(TITLE).collect();
    text.trim().to_string()
}

/// A size the server takes.
pub(crate) fn fits(w: u16, h: u16) -> (u16, u16) {
    (w.clamp(MIN.0, MAX.0), h.clamp(MIN.1, MAX.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_one_short_line_without_tricks() {
        assert_eq!(title(b"  xterm "), "xterm");
        assert_eq!(title("a\u{202e}b\nc\u{200b}d".as_bytes()), "abcd");
        assert_eq!(title(&[0xff, b'x']), "\u{fffd}x");
        assert_eq!(title("ж".repeat(5000).as_bytes()).chars().count(), TITLE);
    }

    #[test]
    fn every_size_the_server_gets_is_in_its_range() {
        assert_eq!(fits(0, 0), MIN);
        assert_eq!(fits(1000, 700), (1000, 700));
        assert_eq!(fits(u16::MAX, u16::MAX), MAX);
    }
}
