//! Offline mode (APP-011): MyXterm connects to nothing by itself. No update check or download, by timer or by hand,
//! and the program's own links copy their address instead of starting the browser. Connections the user opens work as
//! always. The update gate reads it ([`crate::updates::Updater::env`]); the status bar says it.

use gpui::{App, ClipboardItem};
use myxterm_l10n::tr;
use std::sync::atomic::{AtomicBool, Ordering};

/// The setting's id (settings_page.rs): a policy that locks it turns it on, never off.
pub(crate) const SETTING: &str = "offline";

static ON: AtomicBool = AtomicBool::new(false);

pub(crate) fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Puts the setting into effect, with a policy lock counted as on.
pub(crate) fn apply(setting: bool) {
    let locked = crate::workspace::settings_page::Policy::current()
        .lock_of(SETTING)
        .is_some();
    ON.store(setting || locked, Ordering::Relaxed);
}

/// A click on one of the program's own web links (help, About, release notes): never one from a terminal.
pub(crate) fn open_own(url: &str, cx: &mut App) {
    if on() {
        cx.write_to_clipboard(ClipboardItem::new_string(url.to_owned()));
    } else {
        cx.open_url(url);
    }
}

/// What a click on such a link does now: its tooltip.
pub(crate) fn own_link_tip(url: &str) -> String {
    if on() {
        tr!(
            "Offline mode is on: a click copies {address}",
            address = url
        )
    } else {
        url.to_owned()
    }
}

/// Under the switch in Settings. The App Store edition never looks for updates, so it doesn't speak of them.
pub(crate) fn help(store: bool) -> &'static str {
    if store {
        return tr!(
            "MyXterm connects to nothing by itself, and its own web links copy the address. Connections you open work as always."
        );
    }
    tr!(
        "MyXterm connects to nothing by itself: no look for updates, and its own web links copy the address. Connections you open work as always."
    )
}

/// The words that find the switch in the Settings search.
pub(crate) fn words(store: bool) -> &'static str {
    if store {
        return tr!(
            ctx = "setting search words",
            "air-gapped, no internet, network, privacy, telemetry"
        );
    }
    tr!(
        ctx = "setting search words",
        "air-gapped, no internet, network, updates, privacy, telemetry"
    )
}

/// The status bar's OFFLINE plate.
pub(crate) fn plate_tip(store: bool) -> &'static str {
    if store {
        return tr!(
            "Offline mode: MyXterm opens no web page by itself. Your own connections work as always. Settings > Security turns it off."
        );
    }
    tr!(
        "Offline mode: MyXterm doesn't look for updates and opens no web page by itself. Your own connections work as always. Settings > Security turns it off."
    )
}

#[cfg(test)]
#[path = "offline_tests.rs"]
mod tests;
