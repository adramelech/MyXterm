//! Settings › Files › Download folder and "Ask where to save each download" (issue #337): where the Files panel's
//! downloads go when a tab has no folder of its own ("Download to…" chooses one per tab). App-wide only, never from a
//! session file or an import.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// The folder from Settings; empty: the system's Downloads folder.
static FOLDER: Mutex<String> = Mutex::new(String::new());
/// Ask with the folder picker before every download.
static ASK: AtomicBool = AtomicBool::new(false);
/// Downloaded files keep the server's modification time (issue #434).
static KEEP_DATES: AtomicBool = AtomicBool::new(true);

/// A double-click on a file in the Files panel shows it instead of downloading it (issue #517).
static CLICK_SHOWS: AtomicBool = AtomicBool::new(false);

/// Many small files of a folder may go as one stream over SSH (XFER-106); uploads too.
static ONE_STREAM: AtomicBool = AtomicBool::new(true);

/// Sets the folder from Settings; only text [`check_folder`] accepts (or empty).
pub(crate) fn set_folder(text: &str) {
    *FOLDER.lock().unwrap_or_else(|e| e.into_inner()) = text.trim().to_string();
}

/// The folder from Settings, as typed; empty when none is set.
pub(crate) fn folder() -> String {
    FOLDER.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn set_ask(on: bool) {
    ASK.store(on, Ordering::Relaxed);
}

pub(crate) fn ask() -> bool {
    ASK.load(Ordering::Relaxed)
}

pub(crate) fn set_click_shows(on: bool) {
    CLICK_SHOWS.store(on, Ordering::Relaxed);
}

pub(crate) fn click_shows() -> bool {
    CLICK_SHOWS.load(Ordering::Relaxed)
}

pub(crate) fn set_keep_dates(on: bool) {
    KEEP_DATES.store(on, Ordering::Relaxed);
}

pub(crate) fn keep_dates() -> bool {
    KEEP_DATES.load(Ordering::Relaxed)
}

pub(crate) fn set_one_stream(on: bool) {
    ONE_STREAM.store(on, Ordering::Relaxed);
}

pub(crate) fn one_stream() -> bool {
    ONE_STREAM.load(Ordering::Relaxed)
}

/// Whether `text` can be the download folder: empty (the system's Downloads), or the full path of a folder that
/// exists now. `Err`: why not, for the row under the field.
pub(crate) fn check_folder(text: &str, is_dir: &dyn Fn(&Path) -> bool) -> Result<(), String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(());
    }
    let p = Path::new(text);
    if !p.is_absolute() {
        return Err(myxterm_l10n::tr!("not a full path").into());
    }
    if !is_dir(p) {
        return Err(myxterm_l10n::tr!("no such folder").into());
    }
    Ok(())
}

/// Where a download goes when its tab has no folder of its own: the folder from Settings while it exists, else the
/// system's Downloads (created when missing). `Err`: the message for the panel; nothing is downloaded. A folder from
/// Settings that is gone (an unmounted volume) is never replaced by another place silently.
pub(crate) fn default_dest() -> Result<PathBuf, String> {
    match folder() {
        f if f.is_empty() => crate::platform::ensure_downloads_dir(),
        f if Path::new(&f).is_dir() => Ok(PathBuf::from(f)),
        f => Err(myxterm_l10n::tr!(
            "The download folder from Settings, {dir}, isn't there; nothing was downloaded. Choose another one in Settings \u{203a} Files, or use Download to\u{2026}",
            dir = f
        )),
    }
}

/// The folder ZMODEM receives into by default: the folder from Settings when it exists, else Downloads.
pub(crate) fn default_dir() -> PathBuf {
    match folder() {
        f if !f.is_empty() && Path::new(&f).is_dir() => PathBuf::from(f),
        _ => crate::platform::downloads_dir(),
    }
}

/// A short name for the footer: the folder's own name, or "Downloads".
pub(crate) fn short_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| dir.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #337: empty is the system's Downloads; anything else must be the full path of a folder that exists.
    #[test]
    fn the_download_folder_must_be_a_full_path_to_a_folder() {
        let yes = |_: &Path| true;
        let no = |_: &Path| false;
        assert!(check_folder("", &no).is_ok());
        assert!(check_folder("   ", &no).is_ok());
        assert!(check_folder("Downloads", &yes).is_err(), "relative");
        let abs = if cfg!(windows) {
            "D:\\Transfers"
        } else {
            "/srv/transfers"
        };
        assert!(check_folder(abs, &yes).is_ok());
        assert!(check_folder(abs, &no).is_err(), "missing");
    }

    /// A folder from Settings that is gone stops the download with a message naming it; it never falls back to
    /// another place. (Global state: set and cleared in one test.)
    #[test]
    fn a_missing_settings_folder_stops_the_download() {
        let tmp = std::env::temp_dir();
        set_folder(&tmp.display().to_string());
        assert_eq!(default_dest().expect("exists"), tmp);
        assert_eq!(default_dir(), tmp);
        let gone = tmp.join("myxterm-no-such-folder-337");
        set_folder(&gone.display().to_string());
        let err = default_dest().expect_err("gone");
        assert!(err.contains("myxterm-no-such-folder-337"), "{err}");
        assert_eq!(default_dir(), crate::platform::downloads_dir());
        set_folder("");
    }

    /// The folder is app-wide: only Settings (the row and the start-up load) sets it, never a session file, an
    /// import or a remote value.
    #[test]
    fn only_settings_set_the_download_folder() {
        for (name, src) in [
            ("sessions_editor", include_str!("session_editor.rs")),
            ("files_panel", include_str!("files_panel.rs")),
            ("file_conn", include_str!("file_conn.rs")),
            ("terminal_view", include_str!("terminal_view.rs")),
        ] {
            assert!(!src.contains("downloads::set_folder("), "{name}");
            assert!(!src.contains("downloads::set_ask("), "{name}");
        }
        let ws = include_str!("workspace.rs");
        assert_eq!(
            ws.matches("downloads::set_folder(&settings.download_folder)")
                .count(),
            1
        );
    }
}
