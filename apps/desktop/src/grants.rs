//! The folders and files the user gave the Mac App Store edition (MAS-001, ADR-0021 point 7).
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
    crate::system_dialog::open_paths(options, cx)
}

/// How many picks are remembered.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn count() -> usize {
    0
}

#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn forget_all() {}

/// The key and certificate files of a connection that starts: none of them is the next one to be forgotten.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn used(_: &[PathBuf]) {}

/// The folder picked last that opens now. May wait for a disk: not on the UI thread.
#[cfg(not(all(feature = "mac-app-store", target_os = "macos")))]
pub(crate) fn last_folder() -> Option<PathBuf> {
    None
}

#[cfg(all(feature = "mac-app-store", target_os = "macos"))]
pub(crate) use store::{count, forget_all, last_folder, open_at_start, pick, used};

#[cfg(all(feature = "mac-app-store", target_os = "macos"))]
mod store {
    use super::*;
    use crate::workspace::say_about_picks;
    use myxterm_mac_sandbox::grants::{self, Refused};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// How many are remembered: Settings draws it in every frame.
    static COUNT: AtomicUsize = AtomicUsize::new(0);

    fn dir() -> Option<PathBuf> {
        myxterm_paths::config_dir().map(|d| d.join("grants"))
    }

    pub(crate) fn pick(options: PathPromptOptions, cx: &mut App) -> Answer {
        let rx = crate::system_dialog::open_paths(options, cx);
        let (tell, told) = futures::channel::oneshot::channel();
        cx.spawn(async move |cx| {
            let Ok(answer) = rx.await else { return };
            let answer = match answer {
                Ok(Some(paths)) => {
                    let (paths, said) = cx
                        .background_executor()
                        .spawn(async move {
                            let said = remember(&paths);
                            (paths, said)
                        })
                        .await;
                    let taken = said.is_ok();
                    let (text, quit) = match said {
                        Ok(gone) => (gone.first().map(|p| crate::edition::forgotten(p)), false),
                        Err(why) => (Some(why.to_owned()), true),
                    };
                    if let Some(text) = text {
                        cx.update(|cx| say_about_picks(text, quit, cx));
                    }
                    Ok(taken.then_some(paths))
                }
                other => other,
            };
            let _ = tell.send(answer);
        })
        .detach();
        told
    }

    /// `Err`: why these aren't taken. `Ok`: what had to be forgotten for them.
    fn remember(paths: &[PathBuf]) -> Result<Vec<PathBuf>, &'static str> {
        let mut gone = Vec::new();
        for p in paths {
            let done = match dir() {
                Some(dir) => grants::remember(&dir, p),
                None if grants::too_wide(p) => Err(Refused::TooWide),
                None if grants::runs_code(p) => Err(Refused::RunsCode),
                None => Ok(Vec::new()),
            };
            match done {
                Ok(more) => gone.extend(more),
                Err(Refused::TooWide) => return Err(crate::edition::too_wide()),
                Err(Refused::RunsCode) => return Err(crate::edition::runs_code()),
                Err(Refused::NotKept(why)) => {
                    // It works now, and is asked for again after a restart.
                    eprintln!("myxterm: a picked path was not remembered: {why}"); // l10n: not-ui log text
                }
            }
        }
        recount();
        Ok(gone)
    }

    fn recount() {
        COUNT.store(dir().map_or(0, |d| grants::count(&d)), Ordering::Relaxed);
    }

    pub(crate) fn used(paths: &[PathBuf]) {
        if let Some(dir) = dir() {
            paths.iter().for_each(|p| grants::used(&dir, p));
        }
    }

    /// Before anything reads a folder of the user's.
    pub(crate) fn open_at_start() {
        if let Some(dir) = dir() {
            let not = grants::open_all(&dir);
            recount();
            if not > 0 {
                eprintln!("myxterm: {not} remembered paths don't open now"); // l10n: not-ui log text
            }
        }
    }

    pub(crate) fn last_folder() -> Option<PathBuf> {
        grants::last_folder(&dir()?)
    }

    pub(crate) fn count() -> usize {
        COUNT.load(Ordering::Relaxed)
    }

    pub(crate) fn forget_all() {
        if let Some(dir) = dir()
            && let Err(e) = grants::forget_all(&dir)
        {
            eprintln!("myxterm: forgetting the picked paths: {e}"); // l10n: not-ui log text
        }
        recount();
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
            ("files_panel.rs", 3),     // uploads, and a file to compare with once
            ("import_view.rs", 1),     // sessions of another program
            ("moba_passwords.rs", 1),  // the same
            ("own_icons.rs", 1),       // an icon: MyXterm keeps a copy
            ("rdp_view.rs", 1),        // files for the remote computer
            ("recordings_view.rs", 1), // a recording: MyXterm keeps a copy
            ("servers_parts.rs", 1),   // the folder of a file server, asked for at every start
            ("web_tab.rs", 1),         // an upload in a web page
            ("xshell_keys.rs", 1),     // the keys in it are copied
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
            let n = (text.matches("= crate::system_dialog::open_paths(")).count();
            if n > 0 {
                found.push((name, n));
            }
        }
        found.sort();
        let found: Vec<(&str, usize)> = found.iter().map(|(f, n)| (f.as_str(), *n)).collect();
        assert_eq!(found, once);
    }
}
