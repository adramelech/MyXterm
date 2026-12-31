// Added by the MyXterm project (EDIT-001), see MYXTERM_PATCH.md.
//! The app may ask before Windows ends it: sign out, restart, shut down.

use std::sync::OnceLock;
use windows::{
    Win32::{
        Foundation::HWND,
        System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy},
    },
    core::HSTRING,
};

static WAITS: OnceLock<fn() -> Option<String>> = OnceLock::new();

/// `waits` is asked, on the main thread, when Windows wants to end the session. With `Some` the session goes on, and the
/// text is the reason that Windows shows beside the app's name. It may be called while the app is borrowed.
pub fn myxterm_before_end(waits: fn() -> Option<String>) {
    let _ = WAITS.set(waits);
}

/// The answer to `WM_QUERYENDSESSION`, sent to the app's own hidden window `handle`.
pub(crate) fn answer(handle: HWND) -> isize {
    let Some(reason) = WAITS.get().and_then(|w| w()) else {
        ended_asking(handle);
        return 1;
    };
    // SAFETY: `handle` is the window this message was sent to, on the thread that made it.
    let _ = unsafe { ShutdownBlockReasonCreate(handle, &HSTRING::from(reason)) };
    0
}

/// The session goes on after all, or nothing waits any more.
pub(crate) fn ended_asking(handle: HWND) {
    // SAFETY: as in `answer`. Without a reason of ours it does nothing.
    let _ = unsafe { ShutdownBlockReasonDestroy(handle) };
}
