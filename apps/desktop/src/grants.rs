//! The folders and files the user gave the Mac App Store edition (MAS-001, ADR-0020 point 7).
//!
//! In the sandbox the app sees only what was picked in macOS's own panel, and only until it quits. Whatever a setting or a
//! session keeps the name of (a key file, a log or download folder, a sync folder, a shared RDP folder, the local side
//! of two panels) is therefore picked through [`pick`], which remembers it for the next start. A file that is only sent
//! once is not remembered. In every other edition this is GPUI's panel and nothing else.

use gpui::{App, PathPromptOptions};
use std::path::PathBuf;

type Answer = futures::channel::oneshot::Receiver<gpui::Result<Option<Vec<PathBuf>>>>;

/// macOS's panel for something the app will need again after a restart.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn pick(options: PathPromptOptions, cx: &mut App) -> Answer {
    cx.prompt_for_paths(options)
}

/// How many picks are remembered.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn count() -> usize {
    0
}

#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn forget_all() {}

/// The folder picked last that opens now. May wait for a disk: not on the UI thread.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn last_folder() -> Option<PathBuf> {
    None
}

#[cfg(all(feature = "mac-app-store", target_os = "macos"))]
pub(crate) use store::{count, forget_all, last_folder, open_at_start, pick};

#[cfg(all(feature = "mac-app-store", target_os = "macos"))]
mod store {
    use super::*;
    use myxterm_mac_sandbox::grants::{self, Refused};

    fn dir() -> Option<PathBuf> {
        myxterm_paths::config_dir().map(|d| d.join("grants"))
    }

    pub(crate) fn pick(options: PathPromptOptions, cx: &mut App) -> Answer {
        let rx = cx.prompt_for_paths(options);
        let (tell, told) = futures::channel::oneshot::channel();
        cx.spawn(async move |cx| {
            let Ok(answer) = rx.await else { return };
            let answer = match answer {
                Ok(Some(paths)) => {
                    let (paths, wide) = cx
                        .background_executor()
                        .spawn(async move {
                            let wide = paths.iter().any(|p| !remember(p));
                            (paths, wide)
                        })
                        .await;
                    if wide {
                        cx.update(crate::workspace::say_too_wide);
                    }
                    Ok((!wide).then_some(paths))
                }
                other => other,
            };
            let _ = tell.send(answer);
        })
        .detach();
        told
    }

    /// False: this pick is refused.
    fn remember(path: &std::path::Path) -> bool {
        let Some(dir) = dir() else {
            return !grants::too_wide(path);
        };
        match grants::remember(&dir, path) {
            Ok(()) => true,
            Err(Refused::TooWide) => false,
            Err(Refused::NotKept(why)) => {
                // It works now, and is asked for again after a restart.
                eprintln!("myxterm: a picked path was not remembered: {why}"); // l10n: not-ui log text
                true
            }
        }
    }

    /// Before anything reads a folder of the user's.
    pub(crate) fn open_at_start() {
        if let Some(dir) = dir() {
            let (_, not) = grants::open_all(&dir);
            if not > 0 {
                eprintln!("myxterm: {not} remembered paths don't open now"); // l10n: not-ui log text
            }
        }
    }

    pub(crate) fn last_folder() -> Option<PathBuf> {
        grants::last_folder(&dir()?)
    }

    pub(crate) fn count() -> usize {
        dir().map_or(0, |d| grants::count(&d))
    }

    pub(crate) fn forget_all() {
        if let Some(dir) = dir()
            && let Err(e) = grants::forget_all(&dir)
        {
            eprintln!("myxterm: forgetting the picked paths: {e}"); // l10n: not-ui log text
        }
    }
}

#[cfg(test)]
mod tests {
    /// REG-307: a panel opened elsewhere than here gives something for once: in the App Store edition it is closed again
    /// after a restart. Whatever a setting or a session keeps the path of (the background picture was the case that showed
    /// it) goes through [`super::pick`]. A new entry here needs that thought.
    #[test]
    fn only_things_used_once_are_picked_without_being_remembered() {
        // File, how many panels, what they are for.
        let once = [
            ("backup_page.rs", 1),     // restore from a backup file
            ("edition_sheet.rs", 1),   // server keys from a file
            ("env_labels_page.rs", 1), // import of labels
            ("files_panel.rs", 2),     // uploads
            ("import_view.rs", 1),     // sessions of another program
            ("moba_passwords.rs", 1),  // the same
            ("nettools_serve.rs", 1),  // the folder of a file server, asked for at every start
            ("rdp_view.rs", 1),        // files for the remote computer
            ("web_tab.rs", 1),         // an upload in a web page
            ("zmodem_card.rs", 1),     // files to send
        ];
        let mut found = Vec::new();
        for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).expect("src") {
            let p = f.expect("entry").path();
            let name = p.file_name().expect("name").to_string_lossy().into_owned();
            if name == "grants.rs" {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let n = text.matches("= cx.prompt_for_paths(").count();
            if n > 0 {
                found.push((name, n));
            }
        }
        found.sort();
        let found: Vec<(&str, usize)> = found.iter().map(|(f, n)| (f.as_str(), *n)).collect();
        assert_eq!(found, once);
    }
}
