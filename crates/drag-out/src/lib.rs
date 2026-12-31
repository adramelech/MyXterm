//! Hands a drag of remote files to the OS (SFTP-108, `docs/design/FILES_DRAG_OUT.md`).
//!
//! macOS: one `NSFilePromiseProvider` per dragged entry. Finder (or any app that takes file promises) says where the
//! entry goes; MyXterm's own download writes it there. Nothing is downloaded before the drop, and nothing is written
//! anywhere but the folder the OS named.
//!
//! The app talks to this crate in three steps:
//! 1. [`arm`] in the `on_drag` constructor, while AppKit dispatches the real `LeftMouseDragged` that started the drag:
//!    it checks the event (type, our window) and keeps it (review M3: never `NSApp.currentEvent` at hand-off time,
//!    which may be a key event when GPUI's 16 ms synthetic replay triggers the hand-off).
//! 2. [`begin`] once, when the pointer first leaves the window: it starts the AppKit drag with the kept event. An
//!    Objective-C exception becomes an error (the app then shows its "Download to…" notice), never an abort.
//! 3. The app reads [`Session::messages`]: [`Message::Write`] when the OS wants an entry written (answered through its
//!    [`Reply`]), [`Message::Ended`] when the OS drag ends.
//!
//! Lifetimes (review M5): `NSFilePromiseProvider.delegate` is weak and promises are written after the drag ended, so
//! [`Session`] owns the delegates, the dragging source and the operation queue; the app keeps it until every promise
//! was answered. Each AppKit completion block is called exactly once: the write handler runs on our own operation
//! queue (never the main thread), sends one [`Message::Write`] and waits for its [`Reply`]; a reply dropped
//! unanswered (session dropped, app quitting) counts as cancelled. The completion block never leaves its thread.
//!
//! Windows (`win.rs`): the same three steps with virtual files. Explorer gets the names at once and reads the contents
//! after the drop, from a private folder the app's download wrote and checked.
//!
//! Linux on X11 (`x11.rs`, no `unsafe`): the file manager names the folder ("direct save"), as Finder does. On Wayland
//! [`arm`] says no: there is no such protocol, and the app hands over files it has downloaded already.
//!
//! This crate exists so that the `unsafe` calls live in one small reviewed file per OS and the app stays
//! `#![forbid(unsafe_code)]` (the same arrangement as `myxterm-title-bar`).

#![cfg_attr(not(any(target_os = "macos", windows)), forbid(unsafe_code))]

use std::path::{Component, Path, PathBuf};

/// One dragged entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Its name on the server. The name given to the OS is computed from it when the OS asks (review M2).
    pub remote_name: String,
    /// A folder (downloaded with everything inside).
    pub is_dir: bool,
    /// Its size on the server (a file).
    pub size: u64,
    /// When it was changed, in seconds since 1970.
    pub modified: Option<u64>,
    /// What is inside a folder, folders before their contents. Only Windows needs it ([`needs_insides`]).
    pub inside: Vec<Inside>,
}

impl Item {
    /// An entry of which only the name and the kind are known.
    pub fn new(remote_name: impl Into<String>, is_dir: bool) -> Item {
        Item {
            remote_name: remote_name.into(),
            is_dir,
            size: 0,
            modified: None,
            inside: Vec::new(),
        }
    }
}

/// Something inside a dragged folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inside {
    /// Its path below the folder, with `/`.
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<u64>,
}

/// How a write ended, for the OS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Written (or the user chose to keep what was there).
    Done,
    /// Not (or not completely) written: why, which the OS may show.
    Failed(String),
    /// Cancelled: the OS shows no error.
    Cancelled,
}

/// The answer to one [`Message::Write`]. Answer it once with [`Reply::send`]; dropping it answers
/// [`Outcome::Cancelled`].
#[derive(Debug)]
pub struct Reply(std::sync::mpsc::Sender<Outcome>);

impl Reply {
    /// Answers the OS.
    pub fn send(self, outcome: Outcome) {
        // The waiting write handler may be gone only if AppKit gave up on it; nothing to tell then.
        let _ = self.0.send(outcome);
    }
}

/// What the OS tells the app about a drag.
#[derive(Debug)]
pub enum Message {
    /// The OS wants entry `index` written into folder `dir` (where the user dropped it).
    Write {
        index: usize,
        dir: PathBuf,
        reply: Reply,
    },
    /// The OS drag ended; `dropped` false: nothing more will be asked for (cancelled, refused, or on Windows also:
    /// Explorer has everything it wanted).
    Ended { dropped: bool },
}

/// Whether this OS can take a drag of remote files.
pub fn supported() -> bool {
    #[cfg(windows)]
    return win::desktop_takes_drags();
    #[cfg(not(windows))]
    cfg!(unix)
}

/// Whether [`Item::inside`] must be known before the drag is handed over: Explorer gets one list of everything.
pub const fn needs_insides() -> bool {
    cfg!(windows)
}

/// Whether the desktop takes only files that exist already: Wayland has no protocol to ask for them after the drop.
pub fn wants_files(window: &impl raw_window_handle::HasWindowHandle) -> bool {
    use raw_window_handle::RawWindowHandle;
    (window.window_handle()).is_ok_and(|h| matches!(h.as_raw(), RawWindowHandle::Wayland(_)))
}

/// Why a write to `url_path` (the file URL the OS gave) is refused, or the folder to write into: the URL's own
/// folder, nowhere else. The path must be absolute, with no `..` or `.` in it, and have a folder and a name.
pub fn destination(url_path: &Path) -> Result<PathBuf, &'static str> {
    if !url_path.is_absolute() {
        return Err("not an absolute path");
    }
    if url_path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("a path with . or ..");
    }
    if url_path.file_name().is_none() {
        return Err("no file name");
    }
    url_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or("no folder")
}

/// The name given for an entry with no usable local name (its write is refused).
#[cfg(any(target_os = "macos", test))]
const PLACEHOLDER: &str = "MyXterm item";

/// A name the OS can be given for `remote_name`: `name`'s answer (the app passes `myxterm_files::local_name`), or a
/// placeholder for an entry with none; its write is then refused, so nothing is written under it.
#[cfg(any(target_os = "macos", test))]
fn promise_name(name: fn(&str) -> Option<String>, remote_name: &str) -> String {
    name(remote_name).unwrap_or_else(|| PLACEHOLDER.to_string())
}

pub mod listing;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win;
#[cfg(target_os = "macos")]
pub use mac::{Armed, Session, arm, begin};
#[cfg(windows)]
pub use win::{Armed, Session, arm, begin};
#[cfg(all(unix, not(target_os = "macos")))]
mod x11;
#[cfg(any(all(unix, not(target_os = "macos")), test))]
mod xds;
#[cfg(all(unix, not(target_os = "macos")))]
pub use x11::{Armed, Session, arm, begin};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_go_only_into_the_folder_of_the_url() {
        let (file, dir) = if cfg!(windows) {
            (r"C:\Users\x\Desktop\a.txt", r"C:\Users\x\Desktop")
        } else {
            ("/Users/x/Desktop/a.txt", "/Users/x/Desktop")
        };
        assert_eq!(destination(Path::new(file)), Ok(PathBuf::from(dir)));
        for bad in ["a.txt", "/", "/Users/x/../etc/a.txt", "relative/a.txt"] {
            assert!(destination(Path::new(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_name_the_system_cant_use_gets_a_placeholder() {
        fn none(_: &str) -> Option<String> {
            None
        }
        fn same(s: &str) -> Option<String> {
            Some(s.to_string())
        }
        assert_eq!(promise_name(none, ".."), "MyXterm item");
        assert_eq!(promise_name(same, "a.txt"), "a.txt");
    }
}
