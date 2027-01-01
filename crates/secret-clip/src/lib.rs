//! A password on the clipboard. Other programs that keep a history of the clipboard are asked to leave it out, it does
//! not go to the person's other devices, and it can be taken back as long as nobody copied anything after it.
//!
//! macOS: the marks of nspasteboard.org, which clipboard managers know, and "this computer only". Windows: the three
//! formats that Windows' own history, its cloud clipboard and other managers look at. Elsewhere [`copy`] gives `None`,
//! and the caller uses the ordinary clipboard.

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod os;
#[cfg(windows)]
#[path = "win.rs"]
mod os;
#[cfg(not(any(target_os = "macos", windows)))]
mod os {
    pub fn copy(_: &str) -> Option<i64> {
        None
    }

    pub fn clear(_: i64) {}
}

/// What was copied, by the system's count of changes: the clipboard is never read back.
#[derive(Debug, PartialEq, Eq)]
pub struct Copied(i64);

/// `None`: this system has no such way, or it refused; nothing was copied.
pub fn copy(secret: &str) -> Option<Copied> {
    os::copy(secret).map(Copied)
}

impl Copied {
    /// Empties the clipboard if this is still what lies there.
    pub fn clear(self) {
        os::clear(self.0);
    }
}
