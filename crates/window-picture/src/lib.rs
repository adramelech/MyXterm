//! The picture the system itself keeps of a window (APP-110). A window that is minimized or behind others draws no frame
//! until somebody looks at it, so after "Lock MyXterm" the system would go on showing what was there before.
//!
//! | System | What [`conceal`] does |
//! |---|---|
//! | Windows | The taskbar, Alt+Tab and "peek" show the app's icon instead of the window (`DWMWA_FORCE_ICONIC_REPRESENTATION`). A hidden window draws anyway |
//! | macOS | A window in the Dock shows the app's icon; one that can't be seen draws a frame now |
//! | Linux | Nothing: no call for it on Wayland or X11. The window draws as soon as the desktop shows it |

#![deny(unsafe_code)]

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// A window of this process, while it is open.
pub struct Of(RawWindowHandle);

pub fn of(window: &impl HasWindowHandle) -> Option<Of> {
    window.window_handle().ok().map(|h| Of(h.as_raw()))
}

/// `on`: the system shows no picture of what is in `window`, one of this process, until it is called with `false`.
/// Whether the system took it.
///
/// On the interface's thread, and never while GPUI's `App` is in use: on macOS the window draws in here.
pub fn conceal(window: Of, on: bool) -> bool {
    sys::conceal(window.0, on)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod sys {
    use super::RawWindowHandle;
    use std::ffi::c_void;

    const DWMWA_FORCE_ICONIC_REPRESENTATION: u32 = 7;

    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(
            hwnd: isize,
            attribute: u32,
            value: *const c_void,
            size: u32,
        ) -> i32;
    }

    pub fn conceal(window: RawWindowHandle, on: bool) -> bool {
        let RawWindowHandle::Win32(w) = window else {
            return false;
        };
        // A Win32 BOOL.
        let value = i32::from(on);
        // SAFETY: `value` is a live, aligned BOOL for the call and `size` says so; it is only read. A window that is
        // gone makes the call fail with an HRESULT.
        let hr = unsafe {
            DwmSetWindowAttribute(
                w.hwnd.get(),
                DWMWA_FORCE_ICONIC_REPRESENTATION,
                (&raw const value).cast::<c_void>(),
                size_of::<i32>() as u32,
            )
        };
        hr >= 0
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod sys {
    use super::RawWindowHandle;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSView, NSWindowOcclusionState};

    pub fn conceal(window: RawWindowHandle, on: bool) -> bool {
        let (RawWindowHandle::AppKit(h), Some(mtm)) = (window, MainThreadMarker::new()) else {
            return false;
        };
        // SAFETY: GPUI's own view of a window that is open: the caller got it from the window just now, on this
        // thread, which is the only one that closes windows.
        let view: &NSView = unsafe { h.ns_view.cast().as_ref() };
        let Some(window) = view.window() else {
            return false;
        };
        let icon = on.then(|| NSApplication::sharedApplication(mtm).applicationIconImage());
        window.setMiniwindowImage(icon.flatten().as_deref());
        let seen = (window.occlusionState()).contains(NSWindowOcclusionState::Visible);
        // One that can be seen gets its frame from the screen; this one would wait until somebody looks.
        if on
            && !seen
            && let Some(layer) = view.layer()
        {
            layer.setNeedsDisplay();
            layer.displayIfNeeded();
        }
        true
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod sys {
    use super::RawWindowHandle;

    pub fn conceal(_: RawWindowHandle, _: bool) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_of_another_kind_is_refused() {
        let other = RawWindowHandle::Web(raw_window_handle::WebWindowHandle::new(1));
        assert!(!conceal(Of(other), true) && !conceal(Of(other), false));
    }

    #[cfg(windows)]
    #[test]
    fn a_window_that_is_gone_is_an_error_and_nothing_else() {
        let gone = std::num::NonZeroIsize::new(0x7FFF_FFF0).expect("a number");
        let gone = raw_window_handle::Win32WindowHandle::new(gone);
        assert!(!conceal(Of(RawWindowHandle::Win32(gone)), true));
    }
}
