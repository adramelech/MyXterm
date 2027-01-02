// Added by the MyXterm project (EDIT-001), see MYXTERM_PATCH.md.
//! The app may ask before macOS ends it: Quit in the Dock, log out, restart, shut down.

use std::sync::OnceLock;

static WAITS: OnceLock<fn() -> bool> = OnceLock::new();

/// `waits` is asked, on the main thread, whenever something wants to end the app, the app's own quit among it. With
/// `true` the app stays open and macOS stops the logout. It may be called while the app is borrowed.
pub fn myxterm_before_end(waits: fn() -> bool) {
    let _ = WAITS.set(waits);
}

pub(crate) fn may_end() -> bool {
    !WAITS.get().is_some_and(|w| w())
}
